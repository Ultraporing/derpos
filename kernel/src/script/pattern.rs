//! The patterns of `case`: `*`, `?`, `[abc]`, `[a-z]` and `[!abc]` (case matters).

/// Does `text` match `pattern`? A `*` can take any number of characters; no recursion, so no pattern can run deep.
pub fn matches(pattern: &str, text: &str) -> bool {
    let (p, t): (alloc::vec::Vec<char>, alloc::vec::Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None; // where the last `*` was, and the text position it has taken up to
    while ti < t.len() {
        let (ok, width) = match p.get(pi) {
            Some('*') => {
                star = Some((pi, ti));
                pi += 1;
                continue;
            }
            Some('?') => (true, 1),
            Some('[') => class(&p, pi, t[ti]),
            Some(&c) => (c == t[ti], 1),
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
    p[pi..].iter().all(|&c| c == '*')
}

/// Does the `[...]` at `p[at]` hold `c`, and how many pattern characters is it (an unclosed `[` is a plain one)?
fn class(p: &[char], at: usize, c: char) -> (bool, usize) {
    let close = p[at + 1..].iter().skip(1).position(|&x| x == ']').map(|e| at + 2 + e);
    let Some(close) = close else { return (c == '[', 1) };
    let mut set = &p[at + 1..close];
    let negate = matches!(set.first(), Some('!' | '^'));
    if negate {
        set = &set[1..];
    }
    let mut hit = false;
    let mut i = 0;
    while i < set.len() {
        if set.get(i + 1) == Some(&'-') && i + 2 < set.len() {
            hit |= set[i] <= c && c <= set[i + 2];
            i += 3;
        } else {
            hit |= set[i] == c;
            i += 1;
        }
    }
    (hit != negate, close - at + 1)
}

pub fn selftest() -> bool {
    matches("abc", "abc")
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
}
