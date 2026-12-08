//! Benchmark: builds a synthetic index shaped like a real Windows drive and times
//! searches against it, comparing with a naive "check every name" loop.
//!
//!     cargo run --release --example bench -- 2000000

use fastfind::index::{Index, NO_PARENT};
use fastfind::search::{search, Query};
use std::time::Instant;

fn main() {
    let n: usize = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(2_000_000);
    let words = ["report", "invoice", "photo", "IMG", "setup", "readme", "config", "backup",
                 "project", "Budget", "notes", "draft", "final", "data", "log", "temp", "Résumé"];
    let exts = ["pdf", "docx", "jpg", "png", "dll", "exe", "txt", "json", "xlsx", "mp4", "rs", "log"];

    let t = Instant::now();
    let mut idx = Index::new();
    let v = idx.add_root("C:");
    let mut rng = 0x2545F4914F6CDD1Du64;
    let mut next = || { rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17; rng };
    let mut dirs = vec![NO_PARENT];
    for i in 0..n {
        let parent = dirs[(next() as usize) % dirs.len()];
        let w1 = words[(next() as usize) % words.len()];
        let w2 = words[(next() as usize) % words.len()];
        if i % 12 == 0 {
            let id = idx.push(v, parent, &format!("{w1} {w2} {}", next() % 1000), true);
            dirs.push(id);
        } else {
            let ext = exts[(next() as usize) % exts.len()];
            idx.push(v, parent, &format!("{w1}_{w2}_{}.{ext}", next() % 100_000), false);
        }
    }
    idx.shrink();
    println!("Built synthetic index: {n} entries, {} MB, {:.2}s\n",
             idx.memory_bytes() >> 20, t.elapsed().as_secs_f64());

    let queries = ["report", "invoice 2024", "zzzz_not_there", "*.pdf", "ext:jpg photo",
                   "résumé", "budget !draft", "\"final_data\"", "folder: project", "q"];
    println!("{:<20} {:>10} {:>12} {:>14}", "query", "matches", "fastfind", "naive loop");
    for q in queries {
        let query = Query::parse(q);
        search(&idx, &query, 20); // warm-up
        let runs = 5;
        let t = Instant::now();
        let mut total = 0;
        for _ in 0..runs {
            total = search(&idx, &query, 20).total;
        }
        let fast = t.elapsed().as_secs_f64() * 1e3 / runs as f64;

        // Naive baseline: lowercase each name and check it, one thread. This is roughly
        // what a simple file search does with names already in memory.
        let needle = q.trim_matches('"').split_whitespace().next().unwrap_or("")
            .trim_start_matches("ext:").trim_start_matches('*').to_lowercase();
        let t = Instant::now();
        let mut c = 0;
        for id in 0..idx.entries.len() as u32 {
            if idx.name(id).to_lowercase().contains(&needle) {
                c += 1;
            }
        }
        std::hint::black_box(c);
        let naive = t.elapsed().as_secs_f64() * 1e3;
        println!("{q:<20} {total:>10} {fast:>9.2} ms {naive:>11.1} ms");
    }
}
