//! `${...}` forms: `${NAME}`, `${#NAME}`, `${NAME:-word}`, `${NAME:=word}`, `${NAME:+word}`, `${NAME:off:len}`,
//! `${NAME/old/new}`, `${NAME//old/new}`, `${NAME#pattern}`, `${NAME##pattern}`, `${NAME%pattern}` and `${NAME%%pattern}`.

use super::{variable_get, variable_set};
use crate::script;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// What a replacement or a substring may grow to.
const MAX_RESULT: usize = 64 * 1024;

/// The value of a name (`?` is the status of the last command, `@` and `*` are all arguments in one text); unset is
/// `None`.
pub fn value_of(name: &str) -> Option<String> {
    match name {
        "?" => Some(format!("{}", script::status())),
        "@" | "*" => Some(super::list::arguments().join(" ")),
        _ => variable_get(name),
    }
}

/// The value of a name for `$NAME`; with `set -u` a name that is not set is an error.
pub fn checked_value(name: &str) -> Result<String, String> {
    match value_of(name) {
        Some(v) => Ok(v),
        None if super::nounset() => Err(format!("{name}: unbound variable (set -u)")),
        None => Ok(String::new()),
    }
}

/// The length of the name at the start of `inner` (a name, `?`, `#`, `@` or `*`).
pub fn name_len(inner: &[char]) -> usize {
    if matches!(inner.first(), Some('?' | '#' | '@' | '*')) {
        return 1;
    }
    inner.iter().take_while(|c| c.is_alphanumeric() || **c == '_').count()
}

/// The value of `${inner}`; `expand` replaces the variables in a word (the default, the numbers, the pattern).
pub fn value(inner: &str, expand: &mut dyn FnMut(&str) -> Result<String, String>) -> Result<String, String> {
    if let Some(array) = super::array::lookup(inner, expand)? {
        return Ok(array);
    }
    let bad = || format!("bad substitution: ${{{inner}}}");
    let chars: Vec<char> = inner.chars().collect();
    if chars.first() == Some(&'#') && chars.len() > 1 {
        let name: String = chars[1..].iter().collect();
        if name_len(&chars[1..]) != chars.len() - 1 {
            return Err(bad());
        }
        if matches!(name.as_str(), "@" | "*") {
            return checked_value("#"); // the number of arguments
        }
        return Ok(format!("{}", value_of(&name).map_or(0, |v| v.chars().count())));
    }
    let n = name_len(&chars);
    let name: String = chars[..n].iter().collect();
    let rest: String = chars[n..].iter().collect();
    let current = value_of(&name);
    if rest.is_empty() {
        return checked_value(&name);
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
        if name.is_empty() || matches!(name.as_str(), "?" | "#" | "@" | "*") {
            return Err(bad());
        }
        variable_set(&name, &word);
        return Ok(word);
    }
    if matches!(name.as_str(), "@" | "*") {
        return Err(bad()); // the forms below cut one text, not a list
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
    // `#` and `##` cut the shortest or longest matching start, `%` and `%%` the end
    let cut_form = [("##", true, true), ("#", true, false), ("%%", false, true), ("%", false, false)]
        .into_iter()
        .find_map(|(mark, front, longest)| rest.strip_prefix(mark).map(|p| (p, front, longest)));
    if let Some((pattern, front, longest)) = cut_form {
        let pattern = expand(pattern)?;
        let trimmed = if front {
            script::trim_prefix(&current, &pattern, longest)
        } else {
            script::trim_suffix(&current, &pattern, longest)
        };
        return trimmed.map(String::from).ok_or_else(|| format!("value too long for ${{{inner}}} (4096 at most)"));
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
