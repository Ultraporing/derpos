//! Here-documents and here-strings: `cat <<EOF` with the lines up to `EOF` as input, `grep x <<< "text"`. The text is
//! fed to the first command as if it came through a pipe, so that command is a filter (`cat`, `grep`, `sort`, ...).

use alloc::string::String;
use alloc::vec::Vec;

/// Most bytes of one here-document (also after its variables are put in).
pub const MAX_BODY: usize = 64 * 1024;

/// The input of a command line.
pub struct Here {
    pub text: String,
    /// Variables and `$( )` in the text are replaced when the line runs (not for `<<'EOF'` and `<<< 'text'`).
    pub expand: bool,
}

/// What a line asks for.
pub enum Spec {
    /// `<<TAG` or `<<-TAG` (tabs in front of the lines are dropped): the lines up to TAG.
    Document { tag: String, tabs: bool, expand: bool },
    /// `<<< word`.
    Text { text: String, expand: bool },
}

fn flip(quote: Option<char>, c: char) -> Option<char> {
    match quote {
        None => Some(c),
        Some(q) if q == c => None,
        other => other,
    }
}

/// The end of the word at the start of `text` (quotes keep spaces in).
fn word_end(text: &str) -> usize {
    let mut quote = None;
    for (i, c) in text.char_indices() {
        match c {
            '"' | '\'' => quote = flip(quote, c),
            c if c.is_whitespace() && quote.is_none() => return i,
            _ => {}
        }
    }
    text.len()
}

/// Finds `<<` or `<<<` outside quotes: the command with the part taken out, and what it asks for.
pub fn split(line: &str) -> Option<(String, Spec)> {
    let mut quote = None;
    let at = line.char_indices().find_map(|(i, c)| match c {
        '"' | '\'' => {
            quote = flip(quote, c);
            None
        }
        '<' if quote.is_none() && line[i..].starts_with("<<") => Some(i),
        _ => None,
    })?;
    let after = &line[at + 2..];
    let string = after.strip_prefix('<');
    let rest = string.unwrap_or(after);
    let tabs = string.is_none() && rest.starts_with('-');
    let rest = if tabs { &rest[1..] } else { rest }.trim_start();
    let end = word_end(rest);
    let (word, tail) = rest.split_at(end);
    if word.is_empty() {
        return None;
    }
    let quoted = word.starts_with(['\'', '"']);
    let plain = crate::pipe::words(word).join(" ");
    let command = alloc::format!("{} {}", line[..at].trim_end(), tail.trim_start()).trim().into();
    let spec = match string {
        Some(_) => Spec::Text { text: plain, expand: !word.starts_with('\'') },
        None => Spec::Document { tag: plain, tabs, expand: !quoted },
    };
    Some((command, spec))
}

/// The lines from `from` up to the one that is only `tag`, and the index of the line after it.
pub fn collect(lines: &[&str], from: usize, tag: &str, tabs: bool) -> Result<(String, usize), &'static str> {
    let mut body = String::new();
    for (n, raw) in lines.iter().enumerate().skip(from) {
        if raw.trim() == tag {
            return Ok((body, n + 1));
        }
        if body.len() + raw.len() + 1 > MAX_BODY {
            return Err("is larger than 64 KiB");
        }
        body.push_str(if tabs { raw.trim_start_matches('\t') } else { raw });
        body.push('\n');
    }
    Err("has no end line")
}

/// Bodies found while reading the file, by the line that asks for them.
pub type Bodies = Vec<(usize, Here)>;
