//! Data files: INI style configuration (`derpos.conf`: `[Section]`, `key = value`, `#` and `;` comments) and JSON
//! (keys, strings, numbers, `true`/`false`/`null`). JSON strings may not span lines; one that is not closed ends
//! at the end of its line.

use super::clike::{ident, is, number_end};
use super::{Class, State};

fn value_class(value: &[char]) -> Class {
    let lower: alloc::vec::Vec<char> = value.iter().map(|c| c.to_ascii_lowercase()).collect();
    if ["yes", "no", "true", "false", "on", "off", "none", "default", "auto"].iter().any(|k| is(&lower, k)) {
        Class::Constant
    } else if !value.is_empty() && value[0].is_ascii_digit() && number_end(value, 0) == value.len() {
        Class::Number
    } else if value.len() >= 2 && matches!(value[0], '"' | '\'') && value.last() == Some(&value[0]) {
        Class::Str
    } else {
        Class::Plain
    }
}

/// One line of an INI style file.
pub fn ini(line: &[char], out: &mut [Class]) {
    let Some(first) = line.iter().position(|c| !c.is_whitespace()) else { return };
    match line[first] {
        '#' | ';' => out[first..].fill(Class::Comment),
        '[' => {
            let end = line.iter().position(|&c| c == ']').map_or(line.len(), |k| k + 1);
            out[first..end].fill(Class::Section);
        }
        _ => {
            let Some(eq) = line.iter().position(|&c| c == '=' || c == ':') else { return };
            out[first..eq].fill(Class::Key);
            let start = (eq + 1..line.len()).find(|&k| !line[k].is_whitespace()).unwrap_or(line.len());
            let end = (start..line.len()).rev().find(|&k| !line[k].is_whitespace()).map_or(start, |k| k + 1);
            let class = value_class(&line[start..end]);
            out[start..end].fill(class);
        }
    }
}

/// One line of JSON.
pub fn json(state: &mut State, line: &[char], out: &mut [Class]) {
    *state = State::default();
    let mut at = 0;
    while at < line.len() {
        let c = line[at];
        at = if c == '"' {
            let mut k = at + 1;
            while k < line.len() && line[k] != '"' {
                k += if line[k] == '\\' { 2 } else { 1 };
            }
            let end = (k + 1).min(line.len());
            let next = line[end..].iter().find(|c| !c.is_whitespace());
            out[at..end].fill(if next == Some(&':') { Class::Key } else { Class::Str });
            end
        } else if c.is_ascii_digit() || (c == '-' && line.get(at + 1).is_some_and(char::is_ascii_digit)) {
            let end = number_end(line, at + 1).max(at + 1);
            out[at..end].fill(Class::Number);
            end
        } else if c.is_ascii_alphabetic() {
            let mut end = at;
            while end < line.len() && ident(line[end]) {
                end += 1;
            }
            if ["true", "false", "null"].iter().any(|k| is(&line[at..end], k)) {
                out[at..end].fill(Class::Constant);
            }
            end
        } else {
            at + 1
        };
    }
}
