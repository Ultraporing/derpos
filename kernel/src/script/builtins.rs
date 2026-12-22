//! Shell commands that exist for scripts but work at the prompt too: `test`, `[[ ]]`, `true`, `false`, `sleep`.

use super::{fail, interrupt, set_status};
use crate::files::Files;
use crate::fs::Kind;
use crate::{cpu, println, task};
use alloc::string::String;
use alloc::vec::Vec;

/// Evaluates the words of `test`; `Err` is a message about misuse.
pub(super) fn evaluate(words: &[&str], files: &mut Files) -> Result<bool, &'static str> {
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
    super::interruptible(|| {
        while !end.expired() && !interrupt::interrupted() {
            task::sleep(1);
        }
    });
}

/// `wait`: until every program in the background of this console has ended. `wait %2`: until program 2 has, and its
/// exit code is the status. Ctrl+C stops waiting (status 130); the programs go on.
fn wait(which: &str, files: &mut Files) {
    let id = which.strip_prefix('%').map(|n| n.parse::<u32>().ok());
    let known = |id: u32| crate::process::job_info().into_iter().find(|job| job.0 == id);
    if id.is_some_and(|id| id.and_then(known).is_none()) {
        println!("wait: no such program (numbers: ps)");
        return fail();
    }
    let id = id.flatten();
    super::interruptible(|| {
        while crate::process::job_info().iter().any(|job| job.2.is_none() && id.is_none_or(|id| id == job.0)) {
            if interrupt::interrupted() {
                return set_status(130);
            }
            crate::shell::serve_background(files); // they may need a file to go on
            task::sleep(1);
        }
        if let Some((_, _, Some(code))) = id.and_then(known) {
            set_status(code);
        }
    });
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
        "[[" => match super::condition::run(args, files) {
            Ok(true) => {}
            Ok(false) => set_status(1),
            Err(message) => {
                println!("[[: {message}");
                set_status(2);
            }
        },
        "wait" if args.trim().is_empty() || args.trim().starts_with('%') => wait(args.trim(), files),
        "sleep" | "wait" => sleep(args),
        _ => return false,
    }
    true
}
