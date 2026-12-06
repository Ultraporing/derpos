//! Shell pipes and redirection: `a | b`, `a > file`, `a >> file`, and the
//! commands that read the output of the one before (`grep`, `sort`, ...).
//! A command's output is collected as text (error messages too).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Splits a line at `|` outside double quotes.
pub fn split_pipeline(line: &str) -> Vec<&str> {
    let (mut parts, mut start, mut quoted) = (Vec::new(), 0, false);
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '|' if !quoted => {
                parts.push(&line[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&line[start..]);
    parts
}

/// A trailing `> file` or `>> file` (outside quotes): the command, append, the file.
pub fn split_redirect(segment: &str) -> (&str, Option<(bool, &str)>) {
    let mut quoted = false;
    for (i, c) in segment.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '>' if !quoted => {
                let append = segment[i + 1..].starts_with('>');
                let file = segment[i + 1 + append as usize..].trim().trim_matches('"');
                return (&segment[..i], Some((append, file)));
            }
            _ => {}
        }
    }
    (segment, None)
}

/// The words of an argument string, with "double quotes" grouping.
fn words(args: &str) -> Vec<String> {
    let (mut out, mut current, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    for c in args.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(core::mem::take(&mut current));
                    any = false;
                }
            }
            c => {
                current.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(current);
    }
    out
}

pub fn is_filter(command: &str) -> bool {
    matches!(command, "grep" | "sort" | "uniq" | "wc" | "head" | "tail" | "cat" | "rev" | "tee")
}

/// Runs a filter on `input`. `read` loads a file when a name is given instead of input.
/// `tee` returns the text unchanged, its file is written by the caller through `written`.
pub fn filter(command: &str, args: &str, input: &str, read: &mut dyn FnMut(&str) -> Result<String, &'static str>, written: &mut Option<String>) -> Result<String, String> {
    let mut flags: Vec<String> = Vec::new();
    let mut rest: Vec<String> = Vec::new();
    for w in words(args) {
        if w.starts_with('-') && w.len() > 1 && rest.is_empty() {
            flags.push(w);
        } else {
            rest.push(w);
        }
    }
    let has = |f: char| flags.iter().any(|x| x.starts_with('-') && x[1..].contains(f) && !x[1..].chars().all(|c| c.is_ascii_digit()));
    let number = flags.iter().find_map(|x| x[1..].parse::<usize>().ok());
    let mut text = String::new();
    let source: &str = match command {
        "grep" => {
            let (pattern, file) = (rest.first().ok_or("usage: grep [-i] [-v] [-c] pattern [file]")?, rest.get(1));
            let owned;
            let source = match file {
                Some(f) => {
                    owned = read(f)?;
                    owned.as_str()
                }
                None => input,
            };
            let fold = |s: &str| if has('i') { s.to_lowercase() } else { String::from(s) };
            let needle = fold(pattern);
            let mut count = 0;
            for line in source.lines() {
                if fold(line).contains(needle.as_str()) != has('v') {
                    count += 1;
                    if !has('c') {
                        text.push_str(line);
                        text.push('\n');
                    }
                }
            }
            if has('c') {
                text = format!("{count}\n");
            }
            return Ok(text);
        }
        _ => match rest.first() {
            Some(f) if command != "tee" => {
                text = read(f)?;
                text.as_str()
            }
            _ => input,
        },
    };
    let owned_source = String::from(source);
    let lines: Vec<&str> = owned_source.lines().collect();
    match command {
        "cat" => text = owned_source.clone(),
        "tee" => {
            *written = rest.first().cloned();
            text = owned_source.clone();
        }
        "sort" => {
            let mut sorted = lines.clone();
            sorted.sort();
            if has('r') {
                sorted.reverse();
            }
            for l in sorted {
                text.push_str(l);
                text.push('\n');
            }
        }
        "uniq" => {
            let mut previous: Option<&str> = None;
            for l in &lines {
                if previous != Some(*l) {
                    text.push_str(l);
                    text.push('\n');
                }
                previous = Some(l);
            }
        }
        "rev" => {
            for l in &lines {
                text.extend(l.chars().rev());
                text.push('\n');
            }
        }
        "wc" => {
            let words = owned_source.split_whitespace().count();
            text = format!("{} lines, {words} words, {} bytes\n", owned_source.matches('\n').count(), owned_source.len());
        }
        "head" | "tail" => {
            let count = number.unwrap_or(10);
            let shown = if command == "head" { &lines[..count.min(lines.len())] } else { &lines[lines.len().saturating_sub(count)..] };
            for l in shown {
                text.push_str(l);
                text.push('\n');
            }
        }
        _ => return Err(format!("{command} cannot read from a pipe")),
    }
    Ok(text)
}
