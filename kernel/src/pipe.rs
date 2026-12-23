//! Shell pipes and redirection: `a | b`, `a > file`, `a >> file`, and the
//! commands that read the output of the one before (`grep`, `sort`, ...).
//! A command's output is collected as text (error messages too).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Opening or closing a quote: a quote character inside the other kind is plain text.
fn toggle(quote: Option<char>, c: char) -> Option<char> {
    match quote {
        None => Some(c),
        Some(q) if q == c => None,
        other => other,
    }
}

/// Splits a line at `|` outside quotes; the `||` of a `[[ ... ]]` at the start of the line is no pipe.
pub fn split_pipeline(line: &str) -> Vec<&str> {
    let (mut parts, mut start, mut quote) = (Vec::new(), 0, None);
    let test = double_test_end(line);
    for (i, c) in line.char_indices() {
        match c {
            '|' if i < test => {}
            '"' | '\'' => quote = toggle(quote, c),
            '|' if quote.is_none() => {
                parts.push(&line[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&line[start..]);
    parts
}

/// Where the `]]` of a line that starts with `[[ ` ends (0 if the line is something else).
fn double_test_end(line: &str) -> usize {
    if !line.trim_start().starts_with("[[ ") {
        return 0;
    }
    let mut quote = None;
    for (i, c) in line.char_indices() {
        let ends = |rest: &str| rest.is_empty() || rest.starts_with(|c: char| c.is_whitespace() || c == '|');
        match c {
            '"' | '\'' => quote = toggle(quote, c),
            ' ' if quote.is_none() && line[i..].starts_with(" ]]") && ends(&line[i + 3..]) => return i + 3,
            _ => {}
        }
    }
    0
}

/// A trailing `> file` or `>> file` (outside quotes): the command, append, the file.
pub fn split_redirect(segment: &str) -> (&str, Option<(bool, &str)>) {
    let mut quote = None;
    for (i, c) in segment.char_indices() {
        match c {
            '"' | '\'' => quote = toggle(quote, c),
            '>' if quote.is_none() => {
                let append = segment[i + 1..].starts_with('>');
                let file = segment[i + 1 + append as usize..].trim().trim_matches('"');
                return (&segment[..i], Some((append, file)));
            }
            _ => {}
        }
    }
    (segment, None)
}

/// The words of an argument string, with "double" and 'single' quotes grouping.
pub fn words(args: &str) -> Vec<String> {
    let (mut out, mut current, mut quote, mut any) = (Vec::new(), String::new(), None, false);
    for c in args.chars() {
        match c {
            '"' | '\'' if quote.is_none() || quote == Some(c) => {
                quote = toggle(quote, c);
                any = true;
            }
            c if c.is_whitespace() && quote.is_none() => {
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
pub fn filter(
    command: &str,
    args: &str,
    input: &str,
    read: &mut dyn FnMut(&str) -> Result<String, &'static str>,
    written: &mut Option<String>,
) -> Result<String, String> {
    let mut flags: Vec<String> = Vec::new();
    let mut rest: Vec<String> = Vec::new();
    for w in words(args) {
        if w.starts_with('-') && w.len() > 1 && rest.is_empty() {
            flags.push(w);
        } else {
            rest.push(w);
        }
    }
    let has = |f: char| {
        flags.iter().any(|x| x.starts_with('-') && x[1..].contains(f) && !x[1..].chars().all(|c| c.is_ascii_digit()))
    };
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
            text = format!(
                "{} lines, {words} words, {} bytes\n",
                owned_source.matches('\n').count(),
                crate::console::text_to_bytes(&owned_source).len()
            );
        }
        "head" | "tail" => {
            let count = number.unwrap_or(10);
            let shown = if command == "head" {
                &lines[..count.min(lines.len())]
            } else {
                &lines[lines.len().saturating_sub(count)..]
            };
            for l in shown {
                text.push_str(l);
                text.push('\n');
            }
        }
        _ => return Err(format!("{command} cannot read from a pipe")),
    }
    Ok(text)
}
