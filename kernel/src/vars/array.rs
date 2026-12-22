//! Indexed arrays: `set A=(one two "three four")`, `set A[2]=x`, `${A[1]}`, `${A[@]}`, `${#A[@]}`, `unset A`.
//! An array is a row of ordinary variables named `A[0]`, `A[1]`, ... and `A[#]` for the number of elements, so it
//! shares their limits (128 variables in all, 4096 characters each) and a script cannot grow one without bound.

use super::{variable_get, variable_set, variable_set_checked, variable_unset};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Most elements of one array.
pub const MAX_ELEMENTS: usize = 64;

fn length(name: &str) -> usize {
    variable_get(&format!("{name}[#]")).and_then(|v| v.parse().ok()).unwrap_or(0).min(MAX_ELEMENTS)
}

fn element(name: &str, index: usize) -> String {
    variable_get(&format!("{name}[{index}]")).unwrap_or_default()
}

/// Every element, in order (an unset one is empty).
pub(super) fn all(name: &str) -> Vec<String> {
    (0..length(name)).map(|i| element(name, i)).collect()
}

/// Forgets the array of that name.
pub fn unset(name: &str) {
    for i in 0..length(name) {
        variable_unset(&format!("{name}[{i}]"));
    }
    variable_unset(&format!("{name}[#]"));
}

/// `NAME=(words)`: the array has exactly these elements afterwards.
pub fn assign(name: &str, words: &[String]) -> Result<(), String> {
    if words.len() > MAX_ELEMENTS {
        return Err(format!("set: an array has at most {MAX_ELEMENTS} elements"));
    }
    let was = length(name);
    // only what is set: a gap is no variable, and writing it as one could take the room the rest needs
    let old: Vec<(String, String)> = (0..was)
        .map(|i| format!("{name}[{i}]"))
        .filter_map(|key| variable_get(&key).map(|value| (key, value)))
        .collect();
    unset(name);
    let mut stored = words.iter().enumerate().all(|(i, word)| variable_set_checked(&format!("{name}[{i}]"), word));
    stored = stored && variable_set_checked(&format!("{name}[#]"), &format!("{}", words.len()));
    if !stored {
        // no half-written array: the old one comes back (it fitted before)
        unset(name);
        if was != 0 {
            variable_set(&format!("{name}[#]"), &format!("{was}"));
        }
        for (key, value) in &old {
            variable_set(key, value);
        }
        return Err(String::from("set: too many variables (128) for this array"));
    }
    Ok(())
}

/// `NAME[index]=value`: the array grows to hold the index (the elements in between are empty).
pub fn set_index(name: &str, index: &str, value: &str) -> Result<(), String> {
    let at = index_of(index)?;
    let full = || String::from("set: too many variables (128) for this array");
    let was = length(name);
    // the elements in between stay unset (they read as empty); the count is written first: it is the one to fail
    if at >= was && !variable_set_checked(&format!("{name}[#]"), &format!("{}", at + 1)) {
        return Err(full());
    }
    if !variable_set_checked(&format!("{name}[{at}]"), value) {
        if at >= was {
            // the count must not claim an element that is not there
            if was == 0 {
                variable_unset(&format!("{name}[#]"));
            } else {
                variable_set(&format!("{name}[#]"), &format!("{was}"));
            }
        }
        return Err(full());
    }
    Ok(())
}

/// A number or an arithmetic expression (variables by name) below `MAX_ELEMENTS`.
fn index_of(text: &str) -> Result<usize, String> {
    let value = crate::arith::eval(text.trim(), &variable_get).map_err(|e| format!("array index: {e}"))?;
    usize::try_from(value)
        .ok()
        .filter(|&i| i < MAX_ELEMENTS)
        .ok_or_else(|| format!("array index {value} is not 0..{MAX_ELEMENTS}"))
}

/// The value of `${inner}` if it is an array form (`A[i]`, `A[@]`, `#A[@]`, `#A[i]`); `None` if it is not one.
pub fn lookup(inner: &str, expand: &mut dyn FnMut(&str) -> Result<String, String>) -> Result<Option<String>, String> {
    let (count, body) = inner.strip_prefix('#').map_or((false, inner), |b| (true, b));
    let name_end = body.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(body.len());
    let (name, rest) = body.split_at(name_end);
    let Some(index) = rest.strip_prefix('[').and_then(|r| r.strip_suffix(']')).filter(|_| !name.is_empty()) else {
        return Ok(None);
    };
    let index = expand(index)?;
    if matches!(index.trim(), "@" | "*") {
        let all = all(name);
        return Ok(Some(if count { format!("{}", all.len()) } else { all.join(" ") }));
    }
    let value = element(name, index_of(&index)?);
    Ok(Some(if count { format!("{}", value.chars().count()) } else { value }))
}

/// `set` with an array on the left: `NAME=(words)` or `NAME[index]=value`; `None` if the line is not one.
pub fn set_form(name: &str, value: &str) -> Option<Result<(), String>> {
    let value = value.trim();
    if let Some(inner) = value.strip_prefix('(').and_then(|v| v.strip_suffix(')')) {
        return Some(assign(name, &crate::pipe::words(inner)));
    }
    let (base, index) = name.strip_suffix(']')?.split_once('[')?;
    let valid = !base.is_empty() && base.chars().all(|c| c.is_alphanumeric() || c == '_');
    valid.then(|| set_index(base, index, value.trim_matches('"')))
}
