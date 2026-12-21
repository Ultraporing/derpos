//! Shell variables: `set NAME=value`, `$NAME` and `${NAME...}` expansion, `$?`, `$#` and `$(( ))`.

mod array;
mod assign;
mod param;

use crate::console::SLOTS;
use crate::{println, script};
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

/// The variables of every console: each shell has its own.
static VARIABLES: crate::sync::Lock<[Vec<(String, String)>; SLOTS]> =
    crate::sync::Lock::new([const { Vec::new() }; SLOTS]);

/// `set -u` of every console: expanding a variable that is not set is an error.
static NOUNSET: [AtomicBool; SLOTS] = [const { AtomicBool::new(false) }; SLOTS];

/// Is `set -u` on for the caller's console?
pub fn nounset() -> bool {
    NOUNSET[(crate::task::console() as usize).min(SLOTS - 1)].load(Ordering::Relaxed)
}

pub fn set_nounset(on: bool) {
    NOUNSET[(crate::task::console() as usize).min(SLOTS - 1)].store(on, Ordering::Relaxed);
}

/// The variables of the caller's console.
fn mine(all: &mut [Vec<(String, String)>; SLOTS]) -> &mut Vec<(String, String)> {
    &mut all[(crate::task::console() as usize).min(SLOTS - 1)]
}

/// Forgets the variables of every console (the duress wipe).
pub fn forget_all() {
    VARIABLES.lock().iter_mut().for_each(Vec::clear);
}

/// Forgets the variables of the caller's screen (a mux pane that starts on a slot used before).
pub fn forget_mine() {
    mine(&mut VARIABLES.lock()).clear();
}

pub fn variable_get(name: &str) -> Option<String> {
    mine(&mut VARIABLES.lock()).iter().find(|(n, _)| n == name).map(|(_, v)| v.clone())
}

/// Sets a variable (silently ignored when 128 are in use).
pub fn variable_set(name: &str, value: &str) {
    let _ = variable_set_checked(name, value);
}

/// Like `variable_set`, but false if the variable could not be stored (the name is too long or 128 are in use).
pub fn variable_set_checked(name: &str, value: &str) -> bool {
    // a variable has a limited size, however a script builds it (the table has a limit of entries as well)
    let value = cut(value, 4096);
    if name.len() > 128 {
        return false;
    }
    let mut all = VARIABLES.lock();
    let variables = mine(&mut all);
    if let Some(entry) = variables.iter_mut().find(|(n, _)| n == name) {
        entry.1 = String::from(value);
    } else if variables.len() < 128 {
        variables.push((String::from(name), String::from(value)));
    } else {
        return false;
    }
    true
}

/// At most `max` bytes of the text, cut at a character boundary.
pub fn cut(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The names of the variables that are set (for Tab completion).
pub fn variable_names() -> Vec<String> {
    mine(&mut VARIABLES.lock()).iter().map(|(n, _)| n.clone()).collect()
}

/// `unset NAME`: the variable, and the array of that name.
pub fn unset(name: &str) {
    variable_unset(name);
    array::unset(name);
}

pub fn variable_unset(name: &str) {
    mine(&mut VARIABLES.lock()).retain(|(n, _)| n != name);
}

/// Replaces `$NAME`, `${NAME}`, `$?` (status of the last command) and `$#` (script arguments) by their value
/// (nothing if unset), except inside 'single quotes'.
pub fn expand(line: &str) -> String {
    expand_checked(line).unwrap_or_else(|error| {
        println!("{error}");
        script::fail();
        String::new()
    })
}

/// The end of `$(( ... ))` whose text starts at `from`: the index of its first closing `)`, parentheses inside counted.
fn arithmetic_end(chars: &[char], from: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = from;
    while i < chars.len() {
        match chars[i] {
            '(' => depth += 1,
            ')' if depth == 0 => return (chars.get(i + 1) == Some(&')')).then_some(i),
            ')' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

/// Runs the command in `$( )` and gives its output; the text is what stands between the parentheses.
pub type Substitute<'a> = &'a mut dyn FnMut(&str) -> Result<String, String>;

/// `expand`, with an error for a bad `$(( ... ))` (the line must then not run).
pub fn expand_checked(line: &str) -> Result<String, String> {
    expand_at(line, 0, &mut None)
}

/// `expand_checked` that also runs `$(command)` through `substitute` (outside 'single quotes').
pub fn expand_with(line: &str, substitute: Substitute) -> Result<String, String> {
    expand_at(line, 0, &mut Some(substitute))
}

/// The end of a `$(` or `${` whose text starts at `from`: the index of the matching closer.
fn closer(chars: &[char], from: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    for (i, &c) in chars.iter().enumerate().skip(from) {
        if c == open {
            depth += 1;
        } else if c == close {
            if depth == 0 {
                return Some(i);
            }
            depth -= 1;
        }
    }
    None
}

fn expand_at(line: &str, depth: usize, sub: &mut Option<Substitute>) -> Result<String, String> {
    if depth > 8 {
        return Err(String::from("expansion nested too deeply"));
    }
    let mut out = String::new();
    let chars: Vec<char> = line.chars().collect();
    let (mut i, mut single) = (0, false);
    while i < chars.len() {
        if chars[i] == '\'' {
            single = !single; // inside 'single quotes' nothing is replaced
        }
        if chars[i] != '$' || single {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        if chars.get(i + 1) == Some(&'(') && chars.get(i + 2) == Some(&'(') {
            let end = arithmetic_end(&chars, i + 3).ok_or_else(|| String::from("arithmetic: missing ))"))?;
            let text: String = chars[i + 3..end].iter().collect();
            let mut eval = |expr: &str| {
                // `$NAME` inside is replaced first, names without `$` are looked up by the evaluator
                let expr = expand_at(expr, depth + 1, &mut None)?;
                crate::arith::eval(&expr, &variable_get).map_err(|e| alloc::format!("arithmetic: {e}"))
            };
            let value = match assign::run(&text, &mut eval)? {
                Some(value) => value,
                None => eval(&text)?,
            };
            out.push_str(&alloc::format!("{value}"));
            i = end + 2;
            continue;
        }
        if chars.get(i + 1) == Some(&'(') {
            let Some(run) = sub.as_mut() else {
                out.push('$');
                i += 1;
                continue;
            };
            let end = closer(&chars, i + 2, '(', ')').ok_or_else(|| String::from("command substitution: missing )"))?;
            let text: String = chars[i + 2..end].iter().collect();
            out.push_str(&run(&text)?);
            i = end + 1;
            continue;
        }
        let braced = chars.get(i + 1) == Some(&'{');
        let start = i + 1 + braced as usize;
        if braced {
            let end = closer(&chars, start, '{', '}');
            let inner: String = end.map_or_else(String::new, |e| chars[start..e].iter().collect());
            match end {
                Some(end) if !inner.is_empty() => {
                    let mut word = |text: &str| expand_at(text, depth + 1, &mut None);
                    out.push_str(&param::value(&inner, &mut word)?);
                    i = end + 1;
                }
                _ => {
                    out.push('$');
                    i += 1;
                }
            }
            continue;
        }
        let end = start + param::name_len(&chars[start..]);
        let name: String = chars[start..end].iter().collect();
        if name.is_empty() {
            out.push('$');
            i += 1;
            continue;
        }
        out.push_str(&param::checked_value(&name)?);
        i = end;
    }
    Ok(out)
}

/// `set`, `set NAME=value`, `unset NAME`.
pub fn set_variable(args: &str) {
    let args = args.trim();
    if args.is_empty() {
        for (name, value) in mine(&mut VARIABLES.lock()).iter() {
            println!("{name}={value}");
        }
        return;
    }
    let Some((name, value)) = args.split_once('=') else {
        println!("usage: set NAME=value");
        script::fail();
        return;
    };
    if let Some(done) = array::set_form(name.trim(), value) {
        if let Err(error) = done {
            println!("{error}");
            script::fail();
        }
        return;
    }
    let (name, value) = (name.trim(), value.trim().trim_matches('"'));
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        println!("set: a name has letters, digits and _");
        return;
    }
    let mut all = VARIABLES.lock();
    let variables = mine(&mut all);
    if let Some(entry) = variables.iter_mut().find(|(n, _)| n == name) {
        entry.1 = String::from(value);
    } else if variables.len() < 128 {
        variables.push((String::from(name), String::from(value)));
    } else {
        println!("set: too many variables");
    }
}
