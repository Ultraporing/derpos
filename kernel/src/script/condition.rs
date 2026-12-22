//! `[[ ... ]]`: the tests of `test`, patterns (`A == a*`), `!`, `&&`, `||` and parentheses. A word in quotes is never
//! an operator, and a quoted character of a pattern stands for itself.

use super::builtins::evaluate;
use super::pattern::{self, Mark};
use crate::files::Files;
use alloc::string::String;
use alloc::vec::Vec;

/// Parentheses and `!` inside each other (each level is a frame of kernel stack).
const MAX_DEPTH: usize = 16;

struct Word {
    text: String,
    /// The same characters as a pattern.
    marks: Vec<Mark>,
    /// Some of it was in quotes.
    quoted: bool,
}

impl Word {
    /// Is this the operator `text`?
    fn is(&self, text: &str) -> bool {
        !self.quoted && self.text == text
    }
}

/// The words of a line; quotes group and are taken off, like `pipe::words` does.
fn words(line: &str) -> Vec<Word> {
    let empty = || Word { text: String::new(), marks: Vec::new(), quoted: false };
    let (mut out, mut word, mut quote) = (Vec::new(), empty(), None);
    for c in line.chars() {
        match c {
            '"' | '\'' if quote.is_none() || quote == Some(c) => {
                quote = if quote.is_some() { None } else { Some(c) };
                word.quoted = true;
            }
            c if c.is_whitespace() && quote.is_none() => {
                if word.quoted || !word.text.is_empty() {
                    out.push(core::mem::replace(&mut word, empty()));
                }
            }
            c => {
                word.text.push(c);
                word.marks.push(if quote.is_some() { Mark::Plain(c) } else { Mark::Pattern(c) });
            }
        }
    }
    if word.quoted || !word.text.is_empty() {
        out.push(word);
    }
    out
}

/// The words after `[[`, which end with `]]`.
pub fn run(args: &str, files: &mut Files) -> Result<bool, &'static str> {
    let mut words = words(args);
    if !words.pop().is_some_and(|w| w.is("]]")) {
        return Err("needs a ]] at the end");
    }
    either(&words, 0, files)
}

/// Where the operator `text` stands outside parentheses.
fn find(words: &[Word], text: &str) -> Result<Option<usize>, &'static str> {
    let (mut depth, mut found) = (0usize, None);
    for (i, word) in words.iter().enumerate() {
        if word.is("(") {
            depth += 1;
        } else if word.is(")") {
            depth = depth.checked_sub(1).ok_or("a ) without (")?;
        } else if depth == 0 && found.is_none() && word.is(text) {
            found = Some(i);
        }
    }
    if depth == 0 { Ok(found) } else { Err("a ( without )") }
}

/// `A || B`: the right side is not looked at if the left one is true.
fn either(mut words: &[Word], depth: usize, files: &mut Files) -> Result<bool, &'static str> {
    while let Some(at) = find(words, "||")? {
        if both(&words[..at], depth, files)? {
            return Ok(true);
        }
        words = &words[at + 1..];
    }
    both(words, depth, files)
}

/// `A && B` binds tighter than `||`.
fn both(mut words: &[Word], depth: usize, files: &mut Files) -> Result<bool, &'static str> {
    while let Some(at) = find(words, "&&")? {
        if !one(&words[..at], depth, files)? {
            return Ok(false);
        }
        words = &words[at + 1..];
    }
    one(words, depth, files)
}

/// One test, `! test` or `( ... )`.
fn one(words: &[Word], depth: usize, files: &mut Files) -> Result<bool, &'static str> {
    if depth > MAX_DEPTH {
        return Err("nested too deeply");
    }
    match words {
        [not, rest @ ..] if not.is("!") => return one(rest, depth + 1, files).map(|v| !v),
        [open, inner @ .., close] if open.is("(") && close.is(")") => return either(inner, depth + 1, files),
        _ => {}
    }
    let equal = |w: &Word| w.is("==") || w.is("=");
    let compares = |w: &Word| equal(w) || w.is("!=");
    // an unquoted empty variable is gone from the expanded line: `[[ $V == x ]]` is `[[ == x ]]` (compares "" with x),
    // `[[ x == $V ]]` is `[[ x == ]]` (compares x with ""), `[[ -n $V ]]` is `[[ -n ]]`
    match words {
        [text, op, to] if compares(op) => Ok(pattern::matches_marks(&to.marks, &text.text) == equal(op)),
        [op, to] if compares(op) => Ok(pattern::matches_marks(&to.marks, "") == equal(op)),
        [text, op] if compares(op) => Ok(text.text.is_empty() == equal(op)),
        [op] if compares(op) => Ok(equal(op)),
        [op] if op.is("-z") => Ok(true),
        [op] if ["-n", "-e", "-f", "-d"].iter().any(|o| op.is(o)) => Ok(false),
        _ => {
            let texts: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
            evaluate(&texts, files)
        }
    }
}
