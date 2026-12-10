//! Shell variables: `set NAME=value`, `$NAME` expansion, `$?` and `$#`.

use crate::{println, script};
use alloc::string::String;
use alloc::vec::Vec;

static VARIABLES: crate::sync::Lock<Vec<(String, String)>> = crate::sync::Lock::new(Vec::new());

pub fn variable_get(name: &str) -> Option<String> {
    VARIABLES.lock().iter().find(|(n, _)| n == name).map(|(_, v)| v.clone())
}

/// Sets a variable (silently ignored when 128 are in use).
pub fn variable_set(name: &str, value: &str) {
    let mut variables = VARIABLES.lock();
    if let Some(entry) = variables.iter_mut().find(|(n, _)| n == name) {
        entry.1 = String::from(value);
    } else if variables.len() < 128 {
        variables.push((String::from(name), String::from(value)));
    }
}

/// The names of the variables that are set (for Tab completion).
pub fn variable_names() -> Vec<String> {
    VARIABLES.lock().iter().map(|(n, _)| n.clone()).collect()
}

pub fn variable_unset(name: &str) {
    VARIABLES.lock().retain(|(n, _)| n != name);
}

/// Replaces `$NAME`, `${NAME}`, `$?` (status of the last command) and `$#` (script arguments) by their value
/// (nothing if unset), except inside 'single quotes'.
pub fn expand(line: &str) -> String {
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
        let braced = chars.get(i + 1) == Some(&'{');
        let start = i + 1 + braced as usize;
        let mut end = start;
        if matches!(chars.get(start), Some('?' | '#')) {
            end += 1;
        } else {
            while end < chars.len() && (chars[end].is_alphanumeric() || chars[end] == '_') {
                end += 1;
            }
        }
        let name: String = chars[start..end].iter().collect();
        if name.is_empty() || (braced && chars.get(end) != Some(&'}')) {
            out.push('$');
            i += 1;
            continue;
        }
        if name == "?" {
            out.push_str(&alloc::format!("{}", script::status()));
        } else if let Some(value) = variable_get(&name) {
            out.push_str(&value);
        }
        i = end + braced as usize;
    }
    out
}

/// `set`, `set NAME=value`, `unset NAME`.
pub fn set_variable(args: &str) {
    let args = args.trim();
    if args.is_empty() {
        for (name, value) in VARIABLES.lock().iter() {
            println!("{name}={value}");
        }
        return;
    }
    let Some((name, value)) = args.split_once('=') else {
        println!("usage: set NAME=value");
        script::fail();
        return;
    };
    let (name, value) = (name.trim(), value.trim().trim_matches('"'));
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        println!("set: a name has letters, digits and _");
        return;
    }
    let mut variables = VARIABLES.lock();
    if let Some(entry) = variables.iter_mut().find(|(n, _)| n == name) {
        entry.1 = String::from(value);
    } else if variables.len() < 128 {
        variables.push((String::from(name), String::from(value)));
    } else {
        println!("set: too many variables");
    }
}
