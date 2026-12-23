//! Assignments inside `$(( ))`: `X = 5`, `X += 2` (also `-= *= /= %=`), `X++`, `X--`, `++X`, `--X`. The value of
//! the whole expression is the new value (the old one for `X++` and `X--`).

use super::variable_set;
use alloc::format;
use alloc::string::String;

fn identifier(text: &str) -> usize {
    let mut end = 0;
    for (i, c) in text.char_indices() {
        let ok = if i == 0 { c.is_alphabetic() || c == '_' } else { c.is_alphanumeric() || c == '_' };
        if !ok {
            break;
        }
        end = i + c.len_utf8();
    }
    end
}

/// `Ok(None)` when `text` is no assignment; `eval` evaluates an expression (variables as in `$(( ))`).
pub fn run(text: &str, eval: &mut dyn FnMut(&str) -> Result<i64, String>) -> Result<Option<i64>, String> {
    let text = text.trim();
    let step = |n: &str, delta: i64, old_value: bool, eval: &mut dyn FnMut(&str) -> Result<i64, String>| {
        let old = eval(n)?;
        let new = old.checked_add(delta).ok_or_else(|| String::from("arithmetic overflow"))?;
        variable_set(n, &format!("{new}"));
        Ok(Some(if old_value { old } else { new }))
    };
    for (mark, delta) in [("++", 1), ("--", -1)] {
        if let Some(name) = text.strip_prefix(mark) {
            let name = name.trim();
            if !name.is_empty() && identifier(name) == name.len() {
                return step(name, delta, false, eval);
            }
        }
        if let Some(name) = text.strip_suffix(mark) {
            let name = name.trim();
            if !name.is_empty() && identifier(name) == name.len() {
                return step(name, delta, true, eval);
            }
        }
    }
    let n = identifier(text);
    if n == 0 {
        return Ok(None);
    }
    let (name, rest) = (&text[..n], text[n..].trim_start());
    let (op, rhs) = match rest.as_bytes() {
        [b'=', b'=', ..] => return Ok(None),
        [b'=', ..] => (None, &rest[1..]),
        [o @ (b'+' | b'-' | b'*' | b'/' | b'%'), b'=', ..] => (Some(*o as char), &rest[2..]),
        _ => return Ok(None),
    };
    let value = match op {
        None => eval(rhs)?,
        Some(op) => eval(&format!("{name} {op} ({rhs})"))?,
    };
    variable_set(name, &format!("{value}"));
    Ok(Some(value))
}
