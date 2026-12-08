//! fastfind: instant file-name search for Windows, built the same way as Everything.
//!
//! - `ntfs`:   reads the NTFS Master File Table directly and follows the change journal.
//! - `walk`:   parallel folder walk for non-NTFS drives, non-admin runs or other OSes.
//! - `index`:  compact in-memory index with all names packed into one buffer.
//! - `search`: parallel SIMD substring scan + query language + ranking.

pub mod builder;
pub mod glob;
pub mod index;
#[cfg(windows)]
pub mod ntfs;
pub mod search;
pub mod walk;
