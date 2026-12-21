//! `${...}` forms: `${NAME}`, `${#NAME}`, `${NAME:-word}`, `${NAME:=word}`, `${NAME:+word}`, `${NAME:off:len}`,
//! `${NAME/old/new}` and `${NAME//old/new}`.

use super::{variable_get, variable_set};
use crate::script;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// What a replacement or a substring may grow to.
const MAX_RESULT: usize = 64 * 1024;

/// The value of a name (`?` is the status of the last command); unset is `None`.
pub fn value_of(name: &str) -> Option<String> {
    if name == "?" { Some(format!("{}", script::status())) } else { variable_get(name) }
}

/// The length of the name at the start of `inner` (a name, `?` or `#`).
pub fn name_len(inner: &[char]) -> usize {
    if matches!(inner.first(), Some('?' | '#')) {
        return 1;
    }
    inner.iter().take_while(|c| c.is_alphanumeric() || **c == '_').count()
}

/// The value of `${inner}`; `expand` replaces the variables in a word (the default, the numbers, the pattern).
pub fn value(inner: &str, expand: &mut dyn FnMut(&str) -> Result<String, String>) -> Result<String, String> {
    let bad = || format!("bad substitution: ${{{inner}}}");
    let chars: Vec<char> = inner.chars().collect();
    if chars.first() == Some(&'#') && chars.len() > 1 {
        let name: String = chars[1..].iter().collect();
        if name_len(&chars[1..]) != chars.len() - 1 {
            return Err(bad());
        }
        return Ok(format!("{}", value_of(&name).map_or(0, |v| v.chars().count())));
    }
    let n = name_len(&chars);
    let name: String = chars[..n].iter().collect();
    let rest: String = chars[n..].iter().collect();
    let current = value_of(&name);
    if rest.is_empty() {
        return Ok(current.unwrap_or_default());
    }
    if let Some(word) = rest.strip_prefix(":-") {
        return match current.filter(|v| !v.is_empty()) {
            Some(v) => Ok(v),
            None => expand(word),
        };
    }
    if let Some(word) = rest.strip_prefix(":+") {
        return if current.is_some_and(|v| !v.is_empty()) { expand(word) } else { Ok(String::new()) };
    }
    if let Some(word) = rest.strip_prefix(":=") {
        if let Some(v) = current.filter(|v| !v.is_empty()) {
            return Ok(v);
        }
        let word = expand(word)?;
        if name.is_empty() || matches!(name.as_str(), "?" | "#") {
            return Err(bad());
        }
        variable_set(&name, &word);
        return Ok(word);
    }
    let current = current.unwrap_or_default();
    if let Some(range) = rest.strip_prefix(':') {
        return substring(&current, &expand(range)?).ok_or_else(bad);
    }
    if let Some(pattern) = rest.strip_prefix('/') {
        let (all, pattern) = match pattern.strip_prefix('/') {
            Some(p) => (true, p),
            None => (false, pattern),
        };
        let (old, new) = pattern.split_once('/').unwrap_or((pattern, ""));
        return Ok(replace(&current, &expand(old)?, &expand(new)?, all));
    }
    Err(bad())
}

/// `off` or `off:len` in characters; a negative `off` counts from the end.
fn substring(text: &str, range: &str) -> Option<String> {
    let (off, len) = match range.split_once(':') {
        Some((o, l)) => (o.trim().parse::<i64>().ok()?, Some(l.trim().parse::<i64>().ok()?)),
        None => (range.trim().parse::<i64>().ok()?, None),
    };
    let total = text.chars().count() as i64;
    let start = if off < 0 { (total + off).max(0) } else { off.min(total) };
    let end = match len {
        None => total,
        Some(l) if l < 0 => return None,
        Some(l) => start.saturating_add(l).min(total),
    };
    Some(text.chars().skip(start as usize).take((end - start) as usize).collect())
}

/// Replaces the first (or every) `old` in `text` by `new`; `old` is plain text.
fn replace(text: &str, old: &str, new: &str, all: bool) -> String {
    if old.is_empty() {
        return String::from(text);
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(old) {
        out.push_str(&rest[..at]);
        out.push_str(new);
        rest = &rest[at + old.len()..];
        if !all || out.len() > MAX_RESULT {
            break;
        }
    }
    out.push_str(rest);
    String::from(super::cut(&out, MAX_RESULT))
}
