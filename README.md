<p align="center">
  <img src="assets/fastfind.png" width="96" alt="FastFind icon">
</p>

<h1 align="center">FastFind</h1>

<p align="center">
  Instant file search for Windows, written in Rust.<br>
  Finds any file on your drives by name in milliseconds, as you type.
</p>

---

Windows Explorer search can take seconds or minutes to find a file by name.
FastFind uses the same approach as [Everything](https://www.voidtools.com/): it reads each
NTFS drive's file table directly, keeps every name in memory, and scans all of them
on every keystroke using SIMD instructions on every CPU core.

> **Status:** early release. Feedback and bug reports are welcome.

## Features

- **Search as you type**: results for millions of files in a few milliseconds.
- **Indexes a whole drive in seconds** by reading the NTFS Master File Table, without
  opening folders. Cloud placeholders (OneDrive) are not downloaded.
- **Live updates**: new, renamed, moved and deleted files show up straight away, using
  the NTFS change journal.
- **Simple, powerful queries**: several words, exact phrases, exclusions, wildcards,
  file-type and file/folder filters.
- **Keyboard friendly**: open, show in Explorer and copy path without touching the mouse.
- **Small and portable**: one .exe, no installer, no background service.
- Also includes **`fastfind-cli`**, a command-line version with the same engine.

## Download

Get `FastFind.exe` from the [Releases](../../releases) page and double-click it.

Fast mode needs administrator rights, because Windows only lets administrators read a
drive's file table. Without them, FastFind falls back to a parallel folder scan, which
is slower and doesn't update live. The app shows a **⚡ Run as administrator** button
when it isn't elevated.

Windows SmartScreen may warn about an unsigned app the first time: click
**More info → Run anyway**.

## Using it

| Search | Finds |
|---|---|
| `report 2024` | names containing both words, in any order |
| `"annual report"` | an exact phrase |
| `!draft` | leaves out names containing "draft" |
| `*.pdf`, `rep?rt*` | wildcards: `*` any text, `?` one character |
| `ext:pdf;docx` | only these file types |
| `file:` / `folder:` | only files / only folders |

| Key | Action |
|---|---|
| Enter / double-click | open |
| Ctrl+Enter | show in File Explorer |
| Ctrl+Shift+C | copy full path |
| ↑ ↓ PgUp PgDn | move through results |
| Esc | clear the search |

Right-click a result for the same actions.

### Command line

```
fastfind-cli.exe                   interactive search over all drives
fastfind-cli.exe invoice 2024      print matches for one query
fastfind-cli.exe --path D:\Work    index only one folder
```

## How it works

| | Windows Explorer search | FastFind |
|---|---|---|
| Building the file list | The Windows Search service crawls folders and file contents | `FSCTL_ENUM_USN_DATA` reads every record from the NTFS Master File Table |
| Staying current | Re-crawls | Follows the NTFS change journal (`FSCTL_READ_USN_JOURNAL`) |
| Searching | Database query, plus a folder walk for places that aren't indexed | One SIMD substring scan ([`memchr::memmem`](https://docs.rs/memchr)) over every name, split across all cores with [rayon](https://docs.rs/rayon) |
| Results | Builds full result items for every match | Ranks with a partial sort, and builds paths only for the rows on screen |

All lowercased names are packed into a single byte buffer separated by `\n`, so a
search is one sequential scan instead of millions of small string comparisons.
Each entry stores only its own name and its parent folder, so memory stays small
and full paths are rebuilt only when shown. Renames and moves update entries in
place, so a renamed folder doesn't need its contents re-indexed.

### Benchmark

Synthetic index of 2 million files on a 2-core machine
(`cargo run --release --example bench -- 2000000`):

| Query | Matches | FastFind | Simple loop |
|---|---:|---:|---:|
| `zzzz_not_there` | 0 | 1.5 ms | 118 ms |
| `"final_data"` | 6,355 | 6.2 ms | 124 ms |
| `ext:jpg photo` | 17,277 | 13 ms | 102 ms |
| `report` | 228,998 | 21 ms | 121 ms |
| `*.pdf` | 153,278 | 26 ms | 103 ms |

## Building from source

Install Rust from [rustup.rs](https://rustup.rs), then:

```
cargo build --release
```

This produces `target\release\FastFind.exe` and `target\release\fastfind-cli.exe`.

Cross-compiling from Linux:

```
rustup target add x86_64-pc-windows-gnu
sudo apt install mingw-w64
CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
  cargo build --release --target x86_64-pc-windows-gnu
```

On Linux and macOS, `fastfind-cli` also works, using the folder-scan indexer.

## Project layout

| Path | What it does |
|---|---|
| `src/app/` | The Windows app ([egui](https://github.com/emilk/egui)): `ui.rs` window, `platform.rs` open/Explorer/admin |
| `src/main.rs` | Command-line version |
| `src/builder.rs` | Indexes all drives; shared by the app and the CLI |
| `src/ntfs.rs` | MFT enumeration and change-journal watcher (Windows only) |
| `src/walk.rs` | Parallel folder-walk fallback |
| `src/index.rs` | Packed in-memory index with in-place renames, moves and deletes |
| `src/search.rs` | Query parser, parallel SIMD scan and ranking |
| `src/glob.rs` | Wildcard matching |
| `examples/bench.rs` | Search benchmark |

## Contributing

Issues and pull requests are welcome. Please run `cargo test` and `cargo clippy`
before sending a PR.

Ideas for next steps:

- Global hotkey and tray icon
- Saving the index to disk for instant startup
- Sorting by size and date modified
- Searching full paths (`\` in the query)
- ReFS and exFAT live updates

## License

[MIT](LICENSE)
