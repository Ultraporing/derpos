//! Lists in a command line: the arguments of a script or function (`$@`, `$*`) and all elements of an array
//! (`${A[@]}`). A list keeps its elements whole: every one that needs it is written with quotes around it, so that the
//! command gets it as one word whatever characters it holds.

use super::{array, variable_get, variable_set_checked, variable_unset};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Most arguments of a script or a function (each one is a variable: `$1`, `$2`, ...).
pub const MAX_ARGUMENTS: usize = 64;

/// The number of arguments (`$#`), bounded.
fn count() -> usize {
    variable_get("#").and_then(|n| n.parse().ok()).unwrap_or(0).min(MAX_ARGUMENTS)
}

/// The arguments `$1`, `$2`, ... of the running script or function.
pub fn arguments() -> Vec<String> {
    (1..=count()).map(|n| variable_get(&format!("{n}")).unwrap_or_default()).collect()
}

/// The elements `${inner}` stands for if it is a list: `@` or `NAME[@]`.
pub(super) fn elements(inner: &str) -> Option<Vec<String>> {
    if inner == "@" {
        return Some(arguments());
    }
    let name = inner.strip_suffix("[@]")?;
    let valid = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    valid.then(|| array::all(name))
}

/// Does the command of this line take a list as separate words? Not where one value is wanted (`set NAME=$@`,
/// `local`, `[[ ]]`): there the elements are joined with spaces.
pub(super) fn takes_words(line: &str) -> bool {
    let (command, rest) = line.trim_start().split_once(' ').unwrap_or((line.trim(), ""));
    match command {
        "[[" | "local" => false,
        "set" => rest.split_once('=').is_some_and(|(_, value)| value.trim_start().starts_with('(')),
        _ => true,
    }
}

/// Puts the elements into `out`. Inside "double" quotes every element is a word (`"x$@y"` with a and b is `"xa" "by"`);
/// outside, elements without special characters stay as they are and empty ones are left out.
pub(super) fn write(out: &mut String, elements: &[String], double: bool) {
    // a " inside "..." : close the quotes, a quoted ", open them again
    let inside = |text: &str| text.replace('"', "\"'\"'\"");
    if double {
        let words: Vec<String> = elements.iter().map(|e| inside(e)).collect();
        out.push_str(&words.join("\" \""));
        return;
    }
    let special = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '|' | '<' | '>');
    let words: Vec<String> = elements
        .iter()
        .filter(|e| !e.is_empty())
        .map(|e| if e.contains(special) { format!("\"{}\"", inside(e)) } else { e.clone() })
        .collect();
    out.push_str(&words.join(" "));
}

/// The positional parameters as they were, for `restore_parameters`.
pub type Saved = Vec<(String, Option<String>)>;

/// Sets `$0`, `$1`.. and `$#` for a script or function; gives back what they were. An error changes nothing.
pub fn swap_parameters(name: &str, args: &[String]) -> Result<Saved, String> {
    if args.len() > MAX_ARGUMENTS {
        return Err(format!("more than {MAX_ARGUMENTS} arguments"));
    }
    let keys = (0..=args.len().max(count()).max(9)).map(|n| format!("{n}")).chain([String::from("#")]);
    let saved: Saved = keys.map(|key| (key.clone(), variable_get(&key))).collect();
    for n in args.len() + 1..saved.len() - 1 {
        variable_unset(&format!("{n}"));
    }
    let stored = variable_set_checked("0", name)
        && args.iter().enumerate().all(|(i, arg)| variable_set_checked(&format!("{}", i + 1), arg))
        && variable_set_checked("#", &format!("{}", args.len()));
    if stored {
        return Ok(saved);
    }
    restore_parameters(saved);
    Err(String::from("too many variables (128) for the arguments"))
}

pub fn restore_parameters(saved: Saved) {
    // first what goes away, so that there is room for what comes back
    saved.iter().filter(|(_, old)| old.is_none()).for_each(|(key, _)| variable_unset(key));
    for (key, old) in &saved {
        if let Some(value) = old {
            variable_set_checked(key, value);
        }
    }
}

/// `shift [n]`: drops the first arguments (1 if no number is given); false if there are not that many.
pub fn shift(args: &str) -> bool {
    let all = arguments();
    let n = if args.trim().is_empty() { Some(1) } else { args.trim().parse::<usize>().ok() };
    let Some(rest) = n.and_then(|n| all.get(n..)) else { return false };
    for i in 1..=all.len() {
        match rest.get(i - 1) {
            Some(value) => variable_set_checked(&format!("{i}"), value),
            None => {
                variable_unset(&format!("{i}"));
                true
            }
        };
    }
    variable_set_checked("#", &format!("{}", rest.len()))
}
