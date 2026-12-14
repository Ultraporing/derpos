//! DOS style wildcards of the Windows find functions. Nothing of the kernel may be used here: derptool tests this
//! file on the host.

extern crate alloc;
use alloc::vec::Vec;

/// `*` stands for any characters, `?` for one (or none before a dot or at the end); case does not count. As on
/// Windows, `name.*` also matches `name` and a pattern that ends in a dot matches names without an extension.
pub fn matches(pattern: &str, name: &str) -> bool {
    let lower = |text: &str| text.chars().flat_map(char::to_lowercase).collect::<Vec<char>>();
    let name = lower(name);
    let pattern = match pattern.strip_suffix('.') {
        Some(stem) if name.contains(&'.') && !stem.is_empty() => return false,
        Some(stem) => lower(stem),
        None => lower(pattern),
    };
    glob(&pattern, &name) || pattern.strip_suffix(&['.', '*']).is_some_and(|stem| glob(stem, &name))
}

/// Which prefixes of the name the pattern matches so far, one pattern character at a time: the time is the product
/// of the two lengths, however many stars there are.
fn glob(pattern: &[char], name: &[char]) -> bool {
    let mut reached = alloc::vec![false; name.len() + 1];
    reached[0] = true;
    for &p in pattern {
        let mut next = alloc::vec![false; name.len() + 1];
        for i in 0..=name.len() {
            match p {
                '*' => next[i] = reached[i] || (i > 0 && next[i - 1]),
                '?' => {
                    let none = reached[i] && (i == name.len() || name[i] == '.');
                    next[i] = none || (i > 0 && reached[i - 1] && name[i - 1] != '.');
                }
                c => next[i] = i > 0 && reached[i - 1] && name[i - 1] == c,
            }
        }
        reached = next;
    }
    reached[name.len()]
}
