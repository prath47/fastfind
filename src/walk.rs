//! Fallback indexer: walks folders in parallel on all CPU cores.
//!
//! Used when the fast NTFS method isn't available: not running as administrator,
//! non-NTFS drives (USB sticks, exFAT), a specific folder, or a non-Windows system.
//! Slower than reading the MFT, but still much faster than a one-thread walk.

use crate::index::{Index, NO_PARENT};
use jwalk::WalkDir;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Adds everything under `root` to the index and returns how many entries were added.
/// `progress` is incremented as entries are added, so a UI can show a live count.
pub fn index_dir(idx: &mut Index, root: &Path, progress: &AtomicUsize) -> usize {
    let vol = idx.add_root(&root.to_string_lossy());
    let mut dirs: HashMap<PathBuf, u32> = HashMap::new();
    let mut count = 0;

    // jwalk reads directories in parallel but yields them parent-before-child,
    // so a folder's id is always known by the time its contents arrive.
    for entry in WalkDir::new(root).skip_hidden(false).follow_links(false).into_iter().flatten() {
        if entry.depth == 0 {
            continue;
        }
        let parent = if entry.depth == 1 {
            NO_PARENT
        } else {
            match dirs.get(entry.parent_path.as_ref()) {
                Some(&p) => p,
                None => continue,
            }
        };
        let is_dir = entry.file_type.is_dir();
        let id = idx.push(vol, parent, &entry.file_name.to_string_lossy(), is_dir);
        if is_dir {
            dirs.insert(entry.path(), id);
        }
        count += 1;
        progress.fetch_add(1, Ordering::Relaxed);
    }
    count
}
