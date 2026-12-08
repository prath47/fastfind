//! Wildcard matching for `*` (any run of characters) and `?` (one character).
//! Linear-time greedy algorithm with single-star backtracking.

pub fn glob_match(pattern: &[char], text: &str) -> bool {
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut star_t = 0usize;

    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            p += 1;
            star_t = t;
        } else if let Some(s) = star {
            p = s + 1;
            star_t += 1;
            t = star_t;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

/// Same algorithm on raw bytes, for ASCII names: no allocation, very fast.
pub fn glob_match_bytes(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut star_t = 0usize;
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == b'?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == b'*' {
            star = Some(p);
            p += 1;
            star_t = t;
        } else if let Some(s) = star {
            p = s + 1;
            star_t += 1;
            t = star_t;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    p == pattern.len()
}

/// The longest run of plain characters in a wildcard pattern. Used to quickly narrow
/// candidates with a fast substring scan before running the full wildcard match.
pub fn longest_literal(pattern: &str) -> String {
    pattern
        .split(['*', '?'])
        .max_by_key(|s| s.len())
        .unwrap_or("")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn m(p: &str, t: &str) -> bool {
        glob_match(&p.chars().collect::<Vec<_>>(), t)
    }
    #[test]
    fn works() {
        assert!(m("*.pdf", "report.pdf"));
        assert!(!m("*.pdf", "report.pdf.txt"));
        assert!(m("rep*2024*", "report_2024_final.docx"));
        assert!(m("a?c", "abc"));
        assert!(!m("a?c", "abbc"));
        assert!(m("*", ""));
        assert!(m("**x", "abcx"));
        assert!(m("ü*", "über"));
        assert!(glob_match_bytes(b"*.pdf", b"report.pdf"));
        assert!(!glob_match_bytes(b"a?c", b"abbc"));
        assert_eq!(longest_literal("*report*2024.pdf"), "2024.pdf");
    }
}
