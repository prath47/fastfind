//! Query parsing and the search engine.
//!
//! How a search runs:
//!   1. Pick the most selective piece of the query (the longest plain-text term).
//!   2. Scan the whole packed name buffer for it with `memchr::memmem`, a SIMD
//!      substring search, split across all CPU cores with rayon. This touches every
//!      name in the index in a few milliseconds.
//!   3. Map each hit back to its file, then check the rest of the query
//!      (other terms, exclusions, wildcards, filters) only on those candidates.
//!   4. Rank, and keep just the top N with a partial sort (no full sort of 100k hits).
//!
//! Query syntax:
//!   report 2024      both words must appear in the name (any order)
//!   "annual report"  exact phrase, including the space
//!   !draft           exclude names containing "draft"
//!   *.pdf  rep?rt    wildcards: * = anything, ? = one character (matches whole name)
//!   ext:pdf;docx     only these extensions
//!   file:  folder:   only files / only folders

use crate::glob::{glob_match, glob_match_bytes, longest_literal};
use crate::index::Index;
use memchr::memmem;
use rayon::prelude::*;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
enum Term {
    /// Plain text, with its SIMD searcher built once per query (not once per file).
    Lit(Vec<u8>, Box<memmem::Finder<'static>>),
    Glob { pattern: Vec<char>, bytes: Vec<u8>, literal: Vec<u8> },
}

impl Term {
    fn parse(s: &str) -> Term {
        let low = s.to_lowercase();
        if low.contains(['*', '?']) {
            Term::Glob {
                literal: longest_literal(&low).into_bytes(),
                pattern: low.chars().collect(),
                bytes: low.into_bytes(),
            }
        } else {
            let finder = Box::new(memmem::Finder::new(low.as_bytes()).into_owned());
            Term::Lit(low.into_bytes(), finder)
        }
    }
    fn literal(&self) -> &[u8] {
        match self {
            Term::Lit(b, _) => b,
            Term::Glob { literal, .. } => literal,
        }
    }
    #[inline]
    fn matches(&self, name: &[u8]) -> bool {
        match self {
            Term::Lit(_, f) => f.find(name).is_some(),
            // ASCII names (the vast majority) are matched byte-by-byte with no allocation.
            Term::Glob { bytes, .. } if name.is_ascii() => glob_match_bytes(bytes, name),
            Term::Glob { pattern, .. } => {
                std::str::from_utf8(name).map(|s| glob_match(pattern, s)).unwrap_or(false)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Any,
    FilesOnly,
    FoldersOnly,
}

#[derive(Debug, Clone)]
pub struct Query {
    terms: Vec<Term>,
    excludes: Vec<Term>,
    exts: Vec<Vec<u8>>,
    kind: Kind,
}

impl Query {
    pub fn parse(input: &str) -> Query {
        let mut q = Query { terms: vec![], excludes: vec![], exts: vec![], kind: Kind::Any };
        for tok in tokenize(input) {
            let lower = tok.to_lowercase();
            if let Some(rest) = tok.strip_prefix('!') {
                if !rest.is_empty() {
                    q.excludes.push(Term::parse(rest));
                }
            } else if let Some(rest) = lower.strip_prefix("ext:") {
                q.exts.extend(
                    rest.split([';', ',']).filter(|e| !e.is_empty())
                        .map(|e| format!(".{}", e.trim_start_matches('.')).into_bytes()),
                );
            } else if lower == "file:" {
                q.kind = Kind::FilesOnly;
            } else if lower == "folder:" || lower == "dir:" {
                q.kind = Kind::FoldersOnly;
            } else {
                q.terms.push(Term::parse(&tok));
            }
        }
        q
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty() && self.exts.is_empty() && self.kind == Kind::Any
    }

    /// Full check of one candidate against everything in the query.
    /// `skip` is the term the SIMD scan already proved is present, if any.
    #[inline]
    fn accepts(&self, idx: &Index, id: u32, skip: Option<usize>) -> bool {
        let e = &idx.entries[id as usize];
        if !e.is_live() {
            return false;
        }
        match self.kind {
            Kind::FilesOnly if e.is_dir() => return false,
            Kind::FoldersOnly if !e.is_dir() => return false,
            _ => {}
        }
        let name = idx.lower_name(id);
        if !self.exts.is_empty() && !self.exts.iter().any(|x| name.ends_with(x)) {
            return false;
        }
        self.terms.iter().enumerate().all(|(i, t)| Some(i) == skip || t.matches(name))
            && !self.excludes.iter().any(|t| t.matches(name))
    }

    /// Lower score = better match. Exact name > starts with > starts a word > anywhere.
    fn rank(&self, idx: &Index, id: u32) -> (u8, u32, u32) {
        let name = idx.lower_name(id);
        let first_term = self.terms.first();
        let first = first_term.map(|t| t.literal()).unwrap_or(&[]);
        let tier = if first.is_empty() {
            3
        } else if name == first {
            0
        } else if name.starts_with(first) {
            1
        } else {
            let pos = match first_term {
                Some(Term::Lit(_, f)) => f.find(name),
                _ => memmem::find(name, first),
            };
            match pos {
                Some(p) if p > 0 && !name[p - 1].is_ascii_alphanumeric() => 2,
                _ => 3,
            }
        };
        (tier, name.len() as u32, id)
    }
}

/// Splits on whitespace, keeping "quoted phrases" together.
fn tokenize(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in s.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub struct Results {
    /// Total number of matches.
    pub total: usize,
    /// The best `limit` matches, best first.
    pub top: Vec<u32>,
    pub elapsed: Duration,
}

pub fn search(idx: &Index, q: &Query, limit: usize) -> Results {
    let start = Instant::now();
    if q.is_empty() {
        return Results { total: 0, top: vec![], elapsed: start.elapsed() };
    }

    // The most selective plain-text piece of the query drives the fast scan.
    // Remember which term it came from so it isn't checked a second time.
    let best_term = q.terms.iter().enumerate().max_by_key(|(_, t)| t.literal().len());
    let single_ext = (q.exts.len() == 1).then(|| q.exts[0].as_slice());
    let (needle, skip): (&[u8], Option<usize>) = match (best_term, single_ext) {
        (Some((i, t)), ext) if t.literal().len() >= ext.map_or(0, |e| e.len()) => {
            (t.literal(), matches!(t, Term::Lit(..)).then_some(i))
        }
        (_, Some(ext)) => (ext, None),
        (_, None) => (&[], None),
    };

    let hits: Vec<u32> = if needle.is_empty() {
        // Nothing to prefilter on (e.g. just "*" or "folder:"): check every entry.
        (0..idx.entries.len() as u32).into_par_iter().filter(|&id| q.accepts(idx, id, None)).collect()
    } else {
        scan(idx, needle).into_par_iter().filter(|&id| q.accepts(idx, id, skip)).collect()
    };
    let total = hits.len();

    // Score every hit once (in parallel), then partially sort: only the best `limit`
    // need to be in order, so 200k matches don't pay for a full sort.
    let mut scored: Vec<((u8, u32, u32), u32)> =
        hits.into_par_iter().map(|id| (q.rank(idx, id), id)).collect();
    if limit > 0 && scored.len() > limit {
        scored.select_nth_unstable(limit - 1);
        scored.truncate(limit);
    }
    scored.sort_unstable();
    let top = scored.into_iter().map(|(_, id)| id).take(limit).collect();
    Results { total, top, elapsed: start.elapsed() }
}

/// Finds every entry whose lowercased name contains `needle`, by running a SIMD
/// substring search over the packed name buffer in parallel chunks.
fn scan(idx: &Index, needle: &[u8]) -> Vec<u32> {
    let finder = memmem::Finder::new(needle);
    let nseg = idx.seg_start.len();
    if nseg == 0 {
        return vec![];
    }
    // ~4 chunks per core so uneven chunks still balance out.
    let chunks = (rayon::current_num_threads() * 4).clamp(1, nseg);
    let per = nseg.div_ceil(chunks);

    (0..chunks)
        .into_par_iter()
        .flat_map_iter(|c| {
            let a = c * per;
            let b = ((c + 1) * per).min(nseg);
            let mut out = Vec::new();
            if a >= b {
                return out.into_iter();
            }
            let lo = idx.seg_start[a] as usize;
            let hi = if b < nseg { idx.seg_start[b] as usize } else { idx.lower.len() };
            let hay = &idx.lower[lo..hi];

            // Hits come in increasing order, so walk the segment list alongside them
            // instead of binary-searching for each one.
            let mut s = a;
            let mut last = u32::MAX;
            for pos in finder.find_iter(hay) {
                let pos = (lo + pos) as u32;
                while s + 1 < b && idx.seg_start[s + 1] <= pos {
                    s += 1;
                }
                let owner = idx.seg_owner[s];
                // Skip stale segments left behind by renames/deletions.
                if owner != last && idx.entries[owner as usize].lstart == idx.seg_start[s] {
                    out.push(owner);
                    last = owner;
                }
            }
            out.into_iter()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::NO_PARENT;

    fn sample() -> Index {
        let mut idx = Index::new();
        let v = idx.add_root("C:");
        let docs = idx.push(v, NO_PARENT, "Documents", true);
        idx.push(v, docs, "Report 2024.pdf", false);
        idx.push(v, docs, "report_draft.docx", false);
        idx.push(v, docs, "Budget.xlsx", false);
        let pics = idx.push(v, NO_PARENT, "Pictures", true);
        idx.push(v, pics, "holiday.jpg", false);
        idx.push(v, pics, "REPORT.png", false);
        idx
    }

    fn names(idx: &Index, q: &str) -> Vec<String> {
        let r = search(idx, &Query::parse(q), 100);
        let mut v: Vec<_> = r.top.iter().map(|&i| idx.name(i).to_string()).collect();
        v.sort();
        v
    }

    #[test]
    fn substring_case_insensitive() {
        let idx = sample();
        assert_eq!(names(&idx, "report"), ["REPORT.png", "Report 2024.pdf", "report_draft.docx"]);
    }
    #[test]
    fn and_exclude_ext_kind() {
        let idx = sample();
        assert_eq!(names(&idx, "report !draft"), ["REPORT.png", "Report 2024.pdf"]);
        assert_eq!(names(&idx, "report ext:pdf;png"), ["REPORT.png", "Report 2024.pdf"]);
        assert_eq!(names(&idx, "\"report 2024\""), ["Report 2024.pdf"]);
        assert_eq!(names(&idx, "folder:"), ["Documents", "Pictures"]);
        assert_eq!(names(&idx, "*.jpg"), ["holiday.jpg"]);
        assert_eq!(names(&idx, "file: ext:xlsx"), ["Budget.xlsx"]);
    }
    #[test]
    fn ranking_and_paths() {
        let idx = sample();
        let r = search(&idx, &Query::parse("report.png"), 10);
        assert_eq!(idx.name(r.top[0]), "REPORT.png");
        let id = search(&idx, &Query::parse("budget"), 1).top[0];
        assert_eq!(idx.path(id), format!("C:{0}Documents{0}Budget.xlsx", std::path::MAIN_SEPARATOR));
    }
    #[test]
    fn live_updates() {
        let mut idx = sample();
        let id = search(&idx, &Query::parse("holiday"), 1).top[0];
        idx.update(id, NO_PARENT, "Vacation.jpg", false);
        assert!(names(&idx, "holiday").is_empty());
        assert_eq!(names(&idx, "vacation"), ["Vacation.jpg"]);
        idx.delete(id);
        assert!(names(&idx, "vacation").is_empty());
        idx.compact();
        assert_eq!(names(&idx, "report").len(), 3);
        assert_eq!(idx.len(), 6);
    }
}
