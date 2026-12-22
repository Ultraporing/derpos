//! Shell-like lines: POSIX shell scripts, DerpScript (`.ds`) and the command line of the DerpOS shell. Words are
//! split as the shell splits them (quotes, `\` escapes, `$` variables); the first word of a command is the command,
//! words starting with `-` are options. In DerpScript a `#` starts a comment only at the start of a line.

use super::clike::{is, number_end};
use super::{Class, STRING, State};

const SHELL_KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac", "function", "in",
    "return", "exit", "export", "local", "select", "time", "!",
];

const DS_KEYWORDS: &[&str] =
    &["if", "then", "else", "end", "repeat", "exit", "set", "source", "trace", "test", "shift"];

/// After these the next word is a command again.
const LEADING: &[&str] = &["if", "then", "else", "elif", "do", "while", "until", "time", "!", "exec", "sudo"];

/// What decides about the first word of a command.
pub struct Mode<'a> {
    /// DerpScript and the DerpOS command line: `#` is no comment in the middle of a line, other keywords.
    pub ds: bool,
    /// The command line: is this a command the shell knows (Command) or not (Unknown)? None: a script's command.
    pub known: Option<&'a dyn Fn(&[char]) -> bool>,
}

fn separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '|' | ';' | '&' | '<' | '>' | '(' | ')')
}

/// `$NAME`, `${NAME}`, `$1`, `$?`, `$#`: the end of the variable at `at` (a `$` alone is no variable).
fn variable(line: &[char], out: &mut [Class], at: usize) -> usize {
    let end = match line.get(at + 1) {
        Some('{') => (at + 2..line.len()).find(|&k| line[k] == '}').map_or(line.len(), |k| k + 1),
        Some(c) if c.is_ascii_digit() || matches!(c, '?' | '#' | '$' | '!' | '@' | '*' | '-') => at + 2,
        Some(c) if *c == '_' || c.is_alphabetic() => {
            let mut k = at + 1;
            while k < line.len() && (line[k] == '_' || line[k].is_alphanumeric()) {
                k += 1;
            }
            k
        }
        _ => return at + 1,
    };
    out[at..end].fill(Class::Variable);
    end
}

/// A quoted part from the quote at `at`: its end, or the line's end with the state saying it goes on.
fn quoted(state: &mut State, line: &[char], out: &mut [Class], at: usize, quote: char) -> usize {
    let mut k = at;
    while k < line.len() {
        if quote == '"' && line[k] == '$' {
            let end = variable(line, out, k);
            if end > k + 1 {
                k = end;
                continue;
            }
        }
        out[k] = Class::Str;
        if line[k] == '\\' && quote == '"' {
            if let Some(next) = out.get_mut(k + 1) {
                *next = Class::Str;
            }
            k += 2;
            continue;
        }
        if line[k] == quote && k > at {
            return k + 1;
        }
        k += 1;
    }
    *state = State { kind: STRING, n: quote as u8 };
    line.len()
}

/// One word from `at`: its end. Quotes and variables are classified here, the rest of it by the caller.
fn word(state: &mut State, line: &[char], out: &mut [Class], at: usize) -> usize {
    let mut k = at;
    while k < line.len() && !separator(line[k]) {
        k = match line[k] {
            '\\' => k + 2,
            q @ ('\'' | '"') => quoted(state, line, out, k, q),
            '$' => variable(line, out, k),
            _ => k + 1,
        };
    }
    k.min(line.len())
}

/// The class of a word as a whole (only its parts that are not quotes or variables get it).
fn word_class(mode: &Mode, w: &[char], command: bool) -> Class {
    let keywords = if mode.ds { DS_KEYWORDS } else { SHELL_KEYWORDS };
    if command {
        if let Some(known) = mode.known {
            return if known(w) { Class::Command } else { Class::Unknown };
        }
        return if keywords.iter().any(|k| is(w, k)) { Class::Keyword } else { Class::Function };
    }
    if w.first() == Some(&'-') && w.len() > 1 {
        Class::Option
    } else if w.first().is_some_and(char::is_ascii_digit) && number_end(w, 0) == w.len() {
        Class::Number
    } else if keywords.iter().any(|k| is(w, k)) && mode.known.is_none() {
        Class::Keyword
    } else {
        Class::Plain
    }
}

/// Classifies one line in the given mode.
pub fn words(mode: &Mode, state: &mut State, line: &[char], out: &mut [Class]) {
    let mut at = 0;
    if state.kind == STRING {
        let quote = state.n as char;
        *state = State::default();
        // the string started on a line before: up to its closing quote
        at = if line.first() == Some(&quote) {
            out[0] = Class::Str;
            1
        } else {
            quoted(state, line, out, 0, quote)
        };
    }
    let mut command = at == 0;
    while at < line.len() && state.kind != STRING {
        let c = line[at];
        if c.is_whitespace() {
            at += 1;
        } else if c == '#' && !mode.ds {
            out[at..].fill(Class::Comment);
            return;
        } else if matches!(c, '|' | ';' | '&' | '(' | ')') {
            command = true;
            at += 1;
        } else if matches!(c, '<' | '>') {
            command = false;
            at += 1;
        } else {
            let end = word(state, line, out, at);
            let class = word_class(mode, &line[at..end], command);
            for k in at..end {
                if out[k] == Class::Plain {
                    out[k] = class;
                }
            }
            command = command && LEADING.iter().any(|k| is(&line[at..end], k));
            at = end.max(at + 1);
        }
    }
}

/// A shell script line (`.sh`): strings go on to the next line.
pub fn shell(state: &mut State, line: &[char], out: &mut [Class], known: Option<&dyn Fn(&[char]) -> bool>) {
    words(&Mode { ds: false, known }, state, line, out);
}

/// A DerpScript line: `#` lines are comments, `@` and `-` in front are markers, then a shell command.
pub fn derpscript(line: &[char], out: &mut [Class]) {
    let Some(first) = line.iter().position(|c| !c.is_whitespace()) else { return };
    if line[first] == '#' {
        out[first..].fill(Class::Comment);
        return;
    }
    let markers = line[first..].iter().take(2).take_while(|c| matches!(c, '@' | '-')).count();
    out[first..first + markers].fill(Class::Preproc);
    let start = first + markers;
    let mut state = State::default(); // a DerpScript line never goes on
    words(&Mode { ds: true, known: None }, &mut state, &line[start..], &mut out[start..]);
}
