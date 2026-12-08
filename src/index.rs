//! The in-memory file index.
//!
//! Layout is built for search speed: every file name is lowercased and packed into
//! ONE contiguous byte buffer (`lower`), separated by `\n` (a byte that can never
//! appear in a file name). A search is then a single SIMD substring scan over that
//! buffer instead of millions of tiny string comparisons, which is how tools like
//! Everything get millisecond search over millions of files.
//!
//! Each name is stored only once, along with an index to its parent folder, so the
//! full path is rebuilt only for the handful of results actually shown.

use std::collections::HashMap;

pub const NO_PARENT: u32 = u32::MAX;
const FLAG_DIR: u8 = 1;
const FLAG_DELETED: u8 = 2;

#[derive(Clone, Copy, Debug)]
pub struct Entry {
    /// Where the lowercased name lives in `Index::lower`.
    pub lstart: u32,
    pub llen: u32,
    /// Where the original-case name lives in `Index::orig`.
    pub ostart: u32,
    pub olen: u32,
    pub parent: u32,
    pub vol: u8,
    flags: u8,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.flags & FLAG_DIR != 0
    }
    pub fn is_live(&self) -> bool {
        self.flags & FLAG_DELETED == 0
    }
}

#[derive(Default)]
pub struct Index {
    /// All lowercased names, each followed by b'\n'. This is what gets searched.
    pub lower: Vec<u8>,
    /// Original-case names, for display.
    pub orig: Vec<u8>,
    pub entries: Vec<Entry>,
    /// Start offset of every name segment in `lower`, in buffer order (always sorted),
    /// and which entry owns it. A renamed file gets a new segment; its old one becomes
    /// garbage that searches skip and `compact()` removes.
    pub seg_start: Vec<u32>,
    pub seg_owner: Vec<u32>,
    /// Root path of each volume / folder that was indexed, e.g. "C:" or "/home/me".
    pub roots: Vec<String>,
    /// Path separator used when building paths.
    pub sep: char,
    /// (volume, NTFS file reference number) -> entry. Used for live updates.
    pub key_map: HashMap<(u8, u64), u32>,
    /// Bumped on every change, so a UI can tell when to refresh its results.
    pub version: u64,
    garbage: usize,
    live: usize,
}

fn lowercase(name: &str) -> String {
    if name.is_ascii() {
        name.to_ascii_lowercase()
    } else {
        name.to_lowercase()
    }
}

impl Index {
    pub fn new() -> Self {
        Index {
            sep: std::path::MAIN_SEPARATOR,
            ..Default::default()
        }
    }

    pub fn add_root(&mut self, root: &str) -> u8 {
        let trimmed = root.trim_end_matches(['\\', '/']);
        self.roots.push(trimmed.to_string());
        (self.roots.len() - 1) as u8
    }

    /// Number of files and folders currently in the index.
    pub fn len(&self) -> usize {
        self.live
    }
    pub fn is_empty(&self) -> bool {
        self.live == 0
    }

    fn append_name(&mut self, id: u32, name: &str) -> (u32, u32, u32, u32) {
        let low = lowercase(name);
        let lstart = self.lower.len() as u32;
        self.lower.extend_from_slice(low.as_bytes());
        self.lower.push(b'\n');
        self.seg_start.push(lstart);
        self.seg_owner.push(id);

        let ostart = self.orig.len() as u32;
        self.orig.extend_from_slice(name.as_bytes());
        (lstart, low.len() as u32, ostart, name.len() as u32)
    }

    /// Adds a file or folder and returns its id.
    pub fn push(&mut self, vol: u8, parent: u32, name: &str, is_dir: bool) -> u32 {
        let id = self.entries.len() as u32;
        let (lstart, llen, ostart, olen) = self.append_name(id, name);
        self.entries.push(Entry {
            lstart,
            llen,
            ostart,
            olen,
            parent,
            vol,
            flags: if is_dir { FLAG_DIR } else { 0 },
        });
        self.live += 1;
        self.version += 1;
        id
    }

    /// Renames and/or moves an existing entry in place. The id stays the same, so
    /// everything inside a renamed folder keeps pointing at it.
    pub fn update(&mut self, id: u32, parent: u32, name: &str, is_dir: bool) {
        let e = self.entries[id as usize];
        let was_live = e.is_live();
        let same_name = was_live && self.name(id) == name;
        let (lstart, llen, ostart, olen) = if same_name {
            (e.lstart, e.llen, e.ostart, e.olen)
        } else {
            self.garbage += e.llen as usize + 1;
            self.append_name(id, name)
        };
        let e = &mut self.entries[id as usize];
        *e = Entry { lstart, llen, ostart, olen, parent, vol: e.vol,
                     flags: if is_dir { FLAG_DIR } else { 0 } };
        if !was_live {
            self.live += 1;
        }
        self.version += 1;
        self.maybe_compact();
    }

    pub fn set_parent(&mut self, id: u32, parent: u32) {
        self.entries[id as usize].parent = parent;
    }

    pub fn delete(&mut self, id: u32) {
        let e = &mut self.entries[id as usize];
        if e.is_live() {
            e.flags |= FLAG_DELETED;
            self.garbage += e.llen as usize + 1;
            self.live -= 1;
        }
        self.version += 1;
        self.maybe_compact();
    }

    /// Lowercased name bytes (what searches match against).
    #[inline]
    pub fn lower_name(&self, id: u32) -> &[u8] {
        let e = &self.entries[id as usize];
        &self.lower[e.lstart as usize..(e.lstart + e.llen) as usize]
    }

    /// Original-case name.
    pub fn name(&self, id: u32) -> &str {
        let e = &self.entries[id as usize];
        std::str::from_utf8(&self.orig[e.ostart as usize..(e.ostart + e.olen) as usize])
            .unwrap_or("?")
    }

    /// Rebuilds the full path by walking up the parent chain.
    pub fn path(&self, id: u32) -> String {
        let mut parts = Vec::new();
        let mut cur = id;
        // Depth guard protects against a corrupt/cyclic parent chain.
        while cur != NO_PARENT && parts.len() < 1024 {
            parts.push(self.name(cur));
            let next = self.entries[cur as usize].parent;
            if next == cur {
                break;
            }
            cur = next;
        }
        let vol = self.entries[id as usize].vol as usize;
        let mut out = self.roots.get(vol).cloned().unwrap_or_default();
        for p in parts.iter().rev() {
            out.push(self.sep);
            out.push_str(p);
        }
        out
    }

    fn maybe_compact(&mut self) {
        // Rebuild the buffers once more than a third of them is dead space.
        if self.garbage > 1 << 20 && self.garbage * 3 > self.lower.len() {
            self.compact();
        }
    }

    /// Rewrites the name buffers without dead space from renames and deletions.
    pub fn compact(&mut self) {
        let mut lower = Vec::with_capacity(self.lower.len() - self.garbage);
        let mut orig = Vec::with_capacity(self.orig.len());
        let mut seg_start = Vec::with_capacity(self.live);
        let mut seg_owner = Vec::with_capacity(self.live);
        for (id, e) in self.entries.iter_mut().enumerate() {
            if !e.is_live() {
                continue;
            }
            let ls = lower.len() as u32;
            lower.extend_from_slice(&self.lower[e.lstart as usize..(e.lstart + e.llen) as usize]);
            lower.push(b'\n');
            let os = orig.len() as u32;
            orig.extend_from_slice(&self.orig[e.ostart as usize..(e.ostart + e.olen) as usize]);
            e.lstart = ls;
            e.ostart = os;
            seg_start.push(ls);
            seg_owner.push(id as u32);
        }
        self.lower = lower;
        self.orig = orig;
        self.seg_start = seg_start;
        self.seg_owner = seg_owner;
        self.garbage = 0;
    }

    /// Releases spare capacity left over from building the index.
    pub fn shrink(&mut self) {
        self.lower.shrink_to_fit();
        self.orig.shrink_to_fit();
        self.entries.shrink_to_fit();
        self.seg_start.shrink_to_fit();
        self.seg_owner.shrink_to_fit();
    }

    /// Approximate memory used by the index, in bytes.
    pub fn memory_bytes(&self) -> usize {
        self.lower.capacity()
            + self.orig.capacity()
            + self.entries.capacity() * std::mem::size_of::<Entry>()
            + self.seg_start.capacity() * 8
            + self.key_map.capacity() * 16
    }
}
