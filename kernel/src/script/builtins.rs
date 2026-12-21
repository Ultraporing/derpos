//! Shell commands that exist for scripts but work at the prompt too: `test`, `[[ ]]`, `true`, `false`, `sleep`.

use super::{fail, interrupt, set_status};
use crate::files::Files;
use crate::fs::Kind;
use crate::{cpu, println, task};
use alloc::string::String;
use alloc::vec::Vec;

/// Evaluates the words of `test`; `Err` is a message about misuse.
fn evaluate(words: &[&str], files: &mut Files) -> Result<bool, &'static str> {
    match words {
        [] => Ok(false),
        ["!", rest @ ..] => evaluate(rest, files).map(|v| !v),
        [one] => Ok(!one.is_empty()),
        ["-z", s] => Ok(s.is_empty()),
        ["-n", s] => Ok(!s.is_empty()),
        ["-e", path] => Ok(files.stat(path).is_ok()),
        ["-f", path] => Ok(files.stat(path).is_ok_and(|e| matches!(e.kind, Kind::File))),
        ["-d", path] => Ok(files.stat(path).is_ok_and(|e| matches!(e.kind, Kind::Directory))),
        [a, "=" | "==", b] => Ok(a == b),
        [a, "!=", b] => Ok(a != b),
        [a, op @ ("-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge"), b] => {
            let (a, b) = (a.parse::<i64>().map_err(|_| "not a number")?, b.parse::<i64>().map_err(|_| "not a number")?);
            Ok(match *op {
                "-eq" => a == b,
                "-ne" => a != b,
                "-lt" => a < b,
                "-le" => a <= b,
                "-gt" => a > b,
                _ => a >= b,
            })
        }
        _ => Err("usage: test [!] -z|-n <text> | -e|-f|-d <path> | <a> =|!= <b> | <a> -eq|-ne|-lt|-le|-gt|-ge <b>"),
    }
}

/// `[[ ... ]]`: like `test`, and `A == pattern` / `A != pattern` match with `*`, `?` and `[...]`.
fn evaluate_double(words: &[&str], quoted: &[bool], files: &mut Files) -> Result<bool, &'static str> {
    let literal = quoted.last() == Some(&true); // of the pattern, whatever the left side is
    match words {
        ["!", rest @ ..] => evaluate_double(rest, quoted.get(1..).unwrap_or(&[]), files).map(|v| !v),
        // a quoted pattern is the text itself: `[[ $A == "a*" ]]` does not match "abc"
        [text, "==" | "=", pattern] if literal => Ok(text == pattern),
        [text, "!=", pattern] if literal => Ok(text != pattern),
        [text, "==" | "=", pattern] => Ok(super::pattern::matches(pattern, text)),
        [text, "!=", pattern] => Ok(!super::pattern::matches(pattern, text)),
        // an unquoted empty variable is gone from the expanded line: `[[ $V == x ]]` is `[[ == x ]]` (compares "" with
        // x), `[[ x == $V ]]` is `[[ x == ]]` (compares x with "")
        ["==" | "=", pattern] => Ok(if literal { pattern.is_empty() } else { super::pattern::matches(pattern, "") }),
        ["!=", pattern] => Ok(if literal { !pattern.is_empty() } else { !super::pattern::matches(pattern, "") }),
        [text, "==" | "="] => Ok(text.is_empty()),
        [text, "!="] => Ok(!text.is_empty()),
        _ => evaluate(words, files),
    }
}

/// For each word of `pipe::words(args)`: was all of it in quotes? (`"a"*` is still a pattern)
fn quoted_flags(args: &str) -> Vec<bool> {
    let (mut out, mut quote, mut any, mut quoted) = (Vec::new(), None, false, true);
    for c in args.chars() {
        match c {
            '"' | '\'' if quote.is_none() || quote == Some(c) => {
                quote = if quote.is_some() { None } else { Some(c) };
                any = true;
            }
            c if c.is_whitespace() && quote.is_none() => {
                if any {
                    out.push(quoted);
                    (any, quoted) = (false, true);
                }
            }
            _ => (any, quoted) = (true, quoted && quote.is_some()),
        }
    }
    if any {
        out.push(quoted);
    }
    out
}

/// `sleep 2`, `sleep 1.5`, `sleep 250ms`: waits, up to an hour; stops early when the script is interrupted.
fn sleep(args: &str) {
    let text = args.trim();
    let milliseconds = match text.strip_suffix("ms") {
        Some(n) => n.trim().parse::<u64>().ok(),
        None => {
            let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
            let fraction: String = fraction.chars().chain("000".chars()).take(3).collect();
            whole.parse::<u64>().ok().zip(fraction.parse::<u64>().ok()).map(|(s, ms)| s.saturating_mul(1000) + ms)
        }
    };
    let Some(milliseconds) = milliseconds.filter(|&ms| ms <= 3_600_000) else {
        println!("usage: sleep <seconds, like 2 or 0.5, or milliseconds like 250ms>, at most an hour");
        fail();
        return;
    };
    let end = cpu::Deadline::after_ms(milliseconds);
    while !end.expired() && !interrupt::interrupted() {
        task::sleep(1);
    }
}

/// Runs the command if it is one of these; false if it is not.
pub fn run(command: &str, args: &str, files: &mut Files) -> bool {
    match command {
        "true" => {}
        "false" => fail(),
        "test" | "[" => {
            let owned = crate::pipe::words(args);
            let mut words: Vec<&str> = owned.iter().map(String::as_str).collect();
            if command == "[" && words.last() == Some(&"]") {
                words.pop();
            }
            match evaluate(&words, files) {
                Ok(true) => {}
                Ok(false) => set_status(1),
                Err(message) => {
                    println!("test: {message}");
                    set_status(2);
                }
            }
        }
        "[[" => {
            let owned = crate::pipe::words(args);
            let mut words: Vec<&str> = owned.iter().map(String::as_str).collect();
            if words.pop() != Some("]]") {
                println!("[[: needs a ]] at the end");
                set_status(2);
                return true;
            }
            match evaluate_double(&words, quoted_flags(args).get(..words.len()).unwrap_or(&[]), files) {
                Ok(true) => {}
                Ok(false) => set_status(1),
                Err(message) => {
                    println!("[[: {message}");
                    set_status(2);
                }
            }
        }
        "sleep" | "wait" => sleep(args),
        _ => return false,
    }
    true
}
