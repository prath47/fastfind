//! Builds the index for all drives (or chosen folders). Shared by the CLI and the app.

use crate::index::Index;
use crate::walk;
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, RwLock};
use std::time::Instant;

/// How one drive or folder was indexed.
#[derive(Clone, Debug)]
pub struct DriveReport {
    pub root: String,
    pub count: usize,
    pub secs: f64,
    /// True when read from the NTFS Master File Table (fast mode).
    pub fast: bool,
    /// True when the drive is kept up to date live.
    pub live: bool,
    pub note: Option<String>,
}

pub struct Built {
    pub index: Index,
    pub drives: Vec<DriveReport>,
    /// True when fast mode was refused because we aren't running as administrator.
    pub needs_admin: bool,
    #[cfg(windows)]
    watches: Vec<crate::ntfs::Watch>,
}

impl Built {
    /// Moves the index behind a lock and starts live-update threads for fast-mode drives.
    pub fn start(self) -> (Arc<RwLock<Index>>, Vec<DriveReport>, bool) {
        let shared = Arc::new(RwLock::new(self.index));
        #[cfg(windows)]
        for w in self.watches {
            crate::ntfs::spawn_watcher(w, shared.clone());
        }
        (shared, self.drives, self.needs_admin)
    }
}

/// Indexes `paths`, or every fixed drive when `paths` is empty.
/// `progress` counts entries as they're added.
pub fn build(paths: &[PathBuf], progress: &AtomicUsize) -> Built {
    let mut idx = Index::new();
    let mut drives = Vec::new();
    #[allow(unused_mut)]
    let mut needs_admin = false;
    #[cfg(windows)]
    let mut watches = Vec::new();

    let walk_one = |idx: &mut Index, root: PathBuf, note: Option<String>| {
        let t = Instant::now();
        let count = walk::index_dir(idx, &root, progress);
        DriveReport {
            root: root.display().to_string(),
            count,
            secs: t.elapsed().as_secs_f64(),
            fast: false,
            live: false,
            note,
        }
    };

    if !paths.is_empty() {
        for p in paths {
            drives.push(walk_one(&mut idx, p.clone(), None));
        }
    } else {
        #[cfg(windows)]
        for (letter, is_ntfs) in crate::ntfs::fixed_drives() {
            let mut note = None;
            if is_ntfs {
                let t = Instant::now();
                match crate::ntfs::index_volume(&mut idx, letter, progress) {
                    Ok((count, w)) => {
                        drives.push(DriveReport {
                            root: format!("{letter}:"),
                            count,
                            secs: t.elapsed().as_secs_f64(),
                            fast: true,
                            live: w.is_some(),
                            note: None,
                        });
                        watches.extend(w);
                        continue;
                    }
                    // ERROR_ACCESS_DENIED: not elevated.
                    Err(e) if e.raw_os_error() == Some(5) => needs_admin = true,
                    Err(e) => note = Some(format!("fast mode unavailable: {e}")),
                }
            }
            drives.push(walk_one(&mut idx, PathBuf::from(format!("{letter}:\\")), note));
        }

        #[cfg(not(windows))]
        {
            let home = std::env::var("HOME").map(PathBuf::from).unwrap_or_else(|_| ".".into());
            drives.push(walk_one(&mut idx, home, None));
        }
    }

    idx.shrink();
    Built {
        index: idx,
        drives,
        needs_admin,
        #[cfg(windows)]
        watches,
    }
}
