//! The patterns of `case`: `*`, `?`, `[abc]`, `[a-z]` and `[!abc]` (case matters).

use alloc::vec::Vec;

/// A character of a pattern.
#[derive(Clone, Copy, PartialEq)]
pub enum Mark {
    /// It means what it means in a pattern (`*`, `[`, ...).
    Pattern(char),
    /// It was in quotes and stands for itself, also inside a `[...]`.
    Plain(char),
}

impl Mark {
    fn char(self) -> char {
        let (Mark::Pattern(c) | Mark::Plain(c)) = self;
        c
    }
}

/// Does `text` match `pattern`?
pub fn matches(pattern: &str, text: &str) -> bool {
    matches_marks(&pattern.chars().map(Mark::Pattern).collect::<Vec<_>>(), text)
}

/// `matches` for a pattern with quoted parts. A `*` can take any number of characters; no recursion, so no pattern can
/// run deep.
pub fn matches_marks(p: &[Mark], text: &str) -> bool {
    use Mark::Pattern;
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None; // where the last `*` was, and the text position it has taken up to
    while ti < t.len() {
        let (ok, width) = match p.get(pi) {
            Some(Pattern('*')) => {
                star = Some((pi, ti));
                pi += 1;
                continue;
            }
            Some(Pattern('?')) => (true, 1),
            Some(Pattern('[')) => class(p, pi, t[ti]),
            Some(c) => (c.char() == t[ti], 1),
            None => (false, 0),
        };
        if ok {
            pi += width;
            ti += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == Pattern('*'))
}

/// Does the `[...]` at `p[at]` hold `c`, and how many pattern characters is it (an unclosed `[` is a plain one)?
fn class(p: &[Mark], at: usize, c: char) -> (bool, usize) {
    let close = p[at + 1..].iter().skip(1).position(|&x| x == Mark::Pattern(']')).map(|e| at + 2 + e);
    let Some(close) = close else { return (c == '[', 1) };
    let mut set = &p[at + 1..close];
    let negate = matches!(set.first(), Some(Mark::Pattern('!' | '^')));
    if negate {
        set = &set[1..];
    }
    let mut hit = false;
    let mut i = 0;
    while i < set.len() {
        if set.get(i + 1) == Some(&Mark::Pattern('-')) && i + 2 < set.len() {
            hit |= set[i].char() <= c && c <= set[i + 2].char();
            i += 3;
        } else {
            hit |= set[i].char() == c;
            i += 1;
        }
    }
    (hit != negate, close - at + 1)
}

/// Longest text `${V#pat}` and `${V%pat}` work on (every cut is a match run, so the work is bounded).
const MAX_TRIM: usize = 4096;

/// `text` without its shortest (or `longest`) leading part that matches `pattern`; `None` if the text is too long.
pub fn trim_prefix<'a>(text: &'a str, pattern: &str, longest: bool) -> Option<&'a str> {
    let cuts = cut_points(text)?;
    let mut ends = cuts.iter().copied();
    let hit = if longest {
        ends.rev().find(|&e| matches(pattern, &text[..e]))
    } else {
        ends.find(|&e| matches(pattern, &text[..e]))
    };
    Some(hit.map_or(text, |e| &text[e..]))
}

/// `text` without its shortest (or `longest`) trailing part that matches `pattern`.
pub fn trim_suffix<'a>(text: &'a str, pattern: &str, longest: bool) -> Option<&'a str> {
    let cuts = cut_points(text)?;
    let mut starts = cuts.iter().copied();
    let hit = if longest {
        starts.find(|&s| matches(pattern, &text[s..]))
    } else {
        starts.rev().find(|&s| matches(pattern, &text[s..]))
    };
    Some(hit.map_or(text, |s| &text[..s]))
}

/// Every character boundary of the text, the start and the end included (none if the text is long).
fn cut_points(text: &str) -> Option<Vec<usize>> {
    if text.len() > MAX_TRIM {
        return None;
    }
    Some(text.char_indices().map(|(i, _)| i).chain(core::iter::once(text.len())).collect())
}

pub fn selftest() -> bool {
    trim_prefix("a/b/c", "*/", false) == Some("b/c")
        && trim_prefix("a/b/c", "*/", true) == Some("c")
        && trim_suffix("f.tar.gz", ".*", false) == Some("f.tar")
        && trim_suffix("f.tar.gz", ".*", true) == Some("f")
        && trim_suffix("abc", "x", true) == Some("abc")
        && matches("abc", "abc")
        && !matches("abc", "abd")
        && matches("*", "")
        && matches("a*c", "abbbc")
        && !matches("a*c", "abbbd")
        && matches("?x", "ax")
        && !matches("?x", "x")
        && matches("[a-c]z", "bz")
        && !matches("[!a-c]z", "bz")
        && matches("*.ds", "x.ds")
        && matches("a*b*c", "aXbYbZc")
        && matches("[", "[")
        && quoted_class()
}

/// `[a"*]-"z]`: the quoted `*`, `]` and `-` are characters of the class.
fn quoted_class() -> bool {
    let plain = |text: &str| text.chars().map(Mark::Plain).collect::<Vec<_>>();
    let open = |text: &str| text.chars().map(Mark::Pattern).collect::<Vec<_>>();
    let class = [open("[a"), plain("*]-"), open("z]")].concat();
    ["a", "*", "]", "-", "z"].iter().all(|c| matches_marks(&class, c))
        && ["b", "[", "", "az"].iter().all(|c| !matches_marks(&class, c))
}
