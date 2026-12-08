use fastfind::index::Index;
use fastfind::search::{search, Query};
use fastfind::builder;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, RwLock};
use std::time::Instant;

const HELP: &str = r#"fastfind - instant file search (works like Everything)

USAGE
    fastfind-cli.exe                index all drives, then search interactively
    fastfind-cli.exe report 2024    index, print matches for one query, exit
    fastfind-cli.exe --path D:\Work index only this folder (repeatable)
    fastfind-cli.exe --limit 50     number of results to show (default 20)

Run as administrator for the fast mode: the whole drive is indexed from the
NTFS Master File Table in seconds and kept up to date live. Without admin it
falls back to a parallel folder scan, which is slower and doesn't live-update.

SEARCH SYNTAX
    report 2024        both words, any order, anywhere in the name
    "annual report"    exact phrase
    !draft             exclude names containing "draft"
    *.pdf  rep?rt*     wildcards (match the whole name)
    ext:pdf;docx       only these extensions
    file:  folder:     only files / only folders

COMMANDS (interactive mode)
    :o N     show result N in File Explorer
    :x N     open result N with its default app
    :limit N show N results per search
    :q       quit"#;

struct Args {
    paths: Vec<PathBuf>,
    limit: usize,
    query: Option<String>,
}

fn parse_args() -> Args {
    let mut a = Args { paths: vec![], limit: 20, query: None };
    let mut words = Vec::new();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" | "/?" => {
                println!("{HELP}");
                std::process::exit(0);
            }
            "--path" => a.paths.extend(it.next().map(PathBuf::from)),
            "--limit" => a.limit = it.next().and_then(|n| n.parse().ok()).unwrap_or(20),
            _ => words.push(arg),
        }
    }
    if !words.is_empty() {
        a.query = Some(words.join(" "));
    }
    a
}

fn main() {
    let args = parse_args();
    let start = Instant::now();
    eprintln!("Indexing...");
    let progress = AtomicUsize::new(0);
    let built = builder::build(&args.paths, &progress);
    if built.needs_admin {
        eprintln!("  Not running as administrator, so drives were scanned the slower way.\n  \
                   Right-click fastfind-cli.exe > Run as administrator for the fast mode.\n");
    }
    let (index, drives, _) = built.start();
    for d in &drives {
        let mode = match (d.fast, d.live) {
            (true, true) => "fast NTFS mode, live updates on",
            (true, false) => "fast NTFS mode",
            _ => "folder scan",
        };
        eprintln!("  {}  {} entries  {:.1}s  ({mode})", d.root, fmt_num(d.count), d.secs);
        if let Some(n) = &d.note {
            eprintln!("      {n}");
        }
    }
    {
        let idx = index.read().unwrap();
        eprintln!(
            "Indexed {} files and folders in {:.1}s ({} MB of memory)\n",
            fmt_num(idx.len()),
            start.elapsed().as_secs_f64(),
            idx.memory_bytes() / (1 << 20)
        );
    }

    if let Some(q) = &args.query {
        let idx = index.read().unwrap();
        let r = search(&idx, &Query::parse(q), args.limit);
        for &id in &r.top {
            println!("{}", display_path(&idx, id));
        }
        eprintln!("\n{} matches in {:.2} ms", fmt_num(r.total), r.elapsed.as_secs_f64() * 1e3);
        return;
    }
    repl(&index, args.limit);
}

fn repl(index: &Arc<RwLock<Index>>, mut limit: usize) {
    println!("Type to search (:help for syntax, :q to quit)");
    let stdin = io::stdin();
    let mut last: Vec<String> = Vec::new();
    loop {
        print!("\nsearch> ");
        let _ = io::stdout().flush();
        let mut line = String::new();
        if stdin.lock().read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        if let Some(cmd) = line.strip_prefix(':') {
            let mut parts = cmd.split_whitespace();
            let name = parts.next().unwrap_or("");
            let num: Option<usize> = parts.next().and_then(|n| n.parse().ok());
            let pick = |n: Option<usize>| n.and_then(|n| last.get(n.wrapping_sub(1)).cloned());
            match name {
                "q" | "quit" | "exit" => break,
                "help" | "h" => println!("{HELP}"),
                "limit" => {
                    limit = num.unwrap_or(limit).max(1);
                    println!("Showing {limit} results per search.");
                }
                "o" | "open" => match pick(num) {
                    Some(p) => reveal_in_explorer(&p),
                    None => println!("Usage: :o N  (N = result number)"),
                },
                "x" | "run" => match pick(num) {
                    Some(p) => open_file(&p),
                    None => println!("Usage: :x N  (N = result number)"),
                },
                _ => println!("Unknown command. Type :help"),
            }
            continue;
        }

        let idx = index.read().unwrap();
        let r = search(&idx, &Query::parse(line), limit);
        last = r.top.iter().map(|&id| display_path(&idx, id)).collect();
        drop(idx);

        for (i, p) in last.iter().enumerate() {
            println!("{:>4}  {p}", i + 1);
        }
        let more = if r.total > last.len() { format!(" (showing {})", last.len()) } else { String::new() };
        println!("  -- {} matches in {:.2} ms{more}", fmt_num(r.total), r.elapsed.as_secs_f64() * 1e3);
    }
}

fn display_path(idx: &Index, id: u32) -> String {
    let mut p = idx.path(id);
    if idx.entries[id as usize].is_dir() {
        p.push(idx.sep);
    }
    p
}

fn fmt_num(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(windows)]
fn reveal_in_explorer(path: &str) {
    use std::os::windows::process::CommandExt;
    let path = path.trim_end_matches('\\');
    let _ = Command::new("explorer.exe").raw_arg(format!("/select,\"{path}\"")).spawn();
}

#[cfg(windows)]
fn open_file(path: &str) {
    use std::os::windows::process::CommandExt;
    let _ = Command::new("explorer.exe").raw_arg(format!("\"{path}\"")).spawn();
}

#[cfg(not(windows))]
fn reveal_in_explorer(path: &str) {
    let dir = std::path::Path::new(path).parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let _ = Command::new("xdg-open").arg(dir).spawn();
}

#[cfg(not(windows))]
fn open_file(path: &str) {
    let _ = Command::new("xdg-open").arg(path).spawn();
}
