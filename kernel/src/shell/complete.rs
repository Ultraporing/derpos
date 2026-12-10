//! Tab completion for both line editors, the text console's and the desktop terminals'. The first Tab completes as
//! far as all candidates agree (a single one completely, a directory with '/', a finished word with a space), the
//! second Tab in a row lists them in columns and shows the prompt and the line again. One Tab reads at most one
//! directory listing; candidates are capped (`candidates::CAP`).

use super::candidates::{self, Found};
use crate::files::Files;
use crate::{console, print, println, text};
use alloc::string::String;
use alloc::vec::Vec;

/// The word under completion.
struct Word {
    /// Byte index in the line where it starts (at its opening quote if it has one).
    start: usize,
    quote: Option<char>,
    /// The typed text, without the quote.
    text: String,
    /// The command of the pipeline segment and its earlier arguments (no command yet: the word is the command).
    command: Option<String>,
    before: Vec<String>,
    /// After `>` or `>>`: a file name.
    redirect: bool,
}

/// Finds the last word of the line, the command it belongs to and the arguments before it.
fn last_word(line: &str) -> Word {
    let (mut quote, mut segment, mut start, mut redirect) = (None, 0, 0, false);
    for (i, c) in line.char_indices() {
        match c {
            '"' | '\'' if quote.is_none() => quote = Some(c),
            c if Some(c) == quote => quote = None,
            '|' if quote.is_none() => (segment, start, redirect) = (i + 1, i + 1, false),
            '>' if quote.is_none() => (start, redirect) = (i + 1, true),
            c if c.is_whitespace() && quote.is_none() => start = i + c.len_utf8(),
            _ => {}
        }
    }
    let raw = &line[start..];
    let (quote, text) = match raw.chars().next() {
        Some(q @ ('"' | '\'')) => (Some(q), raw[1..].trim_end_matches(q)),
        _ => (None, raw),
    };
    let head = if redirect { "" } else { &line[segment..start] };
    let mut words = crate::pipe::words(head);
    let command = (!words.is_empty()).then(|| words.remove(0));
    Word { start, quote, text: String::from(text), command, before: words, redirect }
}

/// The candidates for the word, with the part of the typed text they replace kept in front (`dir/` of a path).
fn candidates(word: &Word, files: &mut Files) -> (String, Found) {
    let text = word.text.as_str();
    if text.starts_with('$') {
        return (String::new(), candidates::variables(text));
    }
    let scripts = matches!(word.command.as_deref(), Some("ds"));
    match &word.command {
        None if !word.redirect && !text.contains('/') => return (String::new(), candidates::commands(text)),
        Some(command) if !word.redirect && !scripts => {
            if let Some(found) = candidates::arguments(files, command, &word.before, text) {
                return (String::new(), found);
            }
        }
        _ => {}
    }
    let (dir, part) = match text.rfind('/') {
        Some(at) => text.split_at(at + 1),
        None => ("", text),
    };
    (String::from(dir), candidates::files(files, dir, part, scripts))
}

/// The longest start all names share (without regard to case if `any_case`), in the first name's spelling.
fn common_start(names: &[(String, bool)], any_case: bool) -> &str {
    let first = names[0].0.as_str();
    let mut end = first.len();
    for (name, _) in &names[1..] {
        let mut shared = 0;
        for ((at, a), b) in first.char_indices().zip(name.chars()) {
            let same = if any_case { a.to_lowercase().eq(b.to_lowercase()) } else { a == b };
            if !same || at >= end {
                break;
            }
            shared = at + a.len_utf8();
        }
        end = end.min(shared);
    }
    &first[..end]
}

/// A word needs quotes when it holds a space or a character the shell reads in its own way.
fn needs_quotes(word: &str) -> bool {
    word.chars().any(|c| c.is_whitespace() || matches!(c, '\'' | '|' | '>' | '<' | ';' | '&' | '#'))
}

/// What a Tab does to `line`: the new line, and the names to list (with how many more there were).
pub struct Outcome {
    pub line: Option<String>,
    pub list: Option<(Vec<String>, usize)>,
}

/// Completes the end of `line`. `again`: the key before was a Tab too, so a choice that is not unique is listed.
pub fn complete(line: &str, again: bool, files: &mut Files) -> Outcome {
    let word = last_word(line);
    let (kept, mut found) = candidates(&word, files);
    let mut none = Outcome { line: None, list: None };
    if found.names.is_empty() {
        return none;
    }
    found.names.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()).then(a.0.cmp(&b.0)));
    found.names.dedup();
    let typed = &word.text[kept.len()..];
    let unique = found.names.len() == 1 && found.more == 0;
    let body = if unique { found.names[0].0.as_str() } else { common_start(&found.names, found.any_case) };
    if !unique && body.chars().count() <= typed.chars().count() {
        if again {
            let names = found.names.iter().map(|(n, dir)| if *dir { alloc::format!("{n}/") } else { n.clone() });
            none.list = Some((names.collect(), found.more));
        }
        return none;
    }
    let directory = unique && found.names[0].1;
    let mut new = String::from(&line[..word.start]);
    let full = alloc::format!("{kept}{body}{}", if directory { "/" } else { "" });
    let quote = word.quote.or(needs_quotes(&full).then_some('"'));
    if let Some(q) = quote {
        new.push(q);
    }
    new.push_str(&full);
    if unique && !directory {
        if let Some(q) = quote {
            new.push(q);
        }
        new.push(' ');
    }
    none.line = (new != line).then_some(new);
    none
}

/// Shows `new` in place of `line` with the fewest key echoes: back to the part both share, then the rest.
pub fn retype(line: &mut String, new: &str) {
    while !new.starts_with(line.as_str()) {
        console::erase(text::erase_char(line));
    }
    for c in new[line.len()..].chars() {
        if text::type_char(line, c) {
            console::put(c);
        }
    }
}

/// Lists names in columns that fit `width`, then the prompt and the line again.
pub fn list(names: &[String], more: usize, line: &str, width: usize) {
    console::put('\n');
    let cell = names.iter().map(|n| text::columns(n)).max().unwrap_or(0) + 2;
    let columns = (width / cell).max(1);
    let rows = names.len().div_ceil(columns);
    for row in 0..rows {
        let mut out = String::new();
        for column in 0..columns {
            // column by column, like ls
            let Some(name) = names.get(column * rows + row) else { break };
            out.push_str(name);
            if column + 1 < columns && (column + 1) * rows + row < names.len() {
                (text::columns(name)..cell).for_each(|_| out.push(' '));
            }
        }
        println!("{out}");
    }
    if more > 0 {
        println!("... and {more} more");
    }
    super::prompt();
    print!("{line}");
}

/// The Tab key of a line editor: completes or lists, echoing what changes. `again`: the key before was a Tab.
pub fn tab(line: &mut String, again: bool, files: &mut Files, width: usize) {
    let outcome = complete(line, again, files);
    if let Some(new) = outcome.line {
        retype(line, &new);
    }
    if let Some((names, more)) = outcome.list {
        list(&names, more, line, width);
    }
}

/// Checks of the command table for `selftest`: every command the policy lets run without a login is in it, and
/// `help` names every entry except the few unlisted ones.
pub fn selftest() -> bool {
    let help_words: Vec<&str> =
        super::HELP.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).filter(|w| !w.is_empty()).collect();
    let table_ok = candidates::COMMANDS.iter().all(|c| candidates::UNLISTED.contains(c) || help_words.contains(c))
        && crate::session::policy::OPEN.iter().all(|c| c.is_empty() || candidates::COMMANDS.contains(c));
    let word = last_word("cat \"my fi");
    let parse_ok = word.quote == Some('"')
        && word.text == "my fi"
        && word.start == 4
        && word.command.as_deref() == Some("cat")
        && last_word("ls | gr").command.is_none()
        && last_word("echo x > ou").redirect
        && last_word("settings set DateTime.Time").before.len() == 1;
    let names = [(String::from("README.TXT"), false), (String::from("readme.md"), false)];
    let start_ok = common_start(&names, true) == "README." && common_start(&names, false).is_empty();
    table_ok && parse_ok && start_ok
}
