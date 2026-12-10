//! `less <file>` and `more <file>`: show a text one screen at a time (docs/edit.md). Also at the end of a pipe
//! (`ls | less`). Space or PgDn is the next page, b or PgUp the one before, the arrow keys and Enter one line, g and
//! G the start and the end, `/` searches, n repeats it, q ends. `more` ends by itself when the end was shown and a
//! key asks for more. The text is never changed; control characters and bytes that are not UTF-8 show as U+FFFD.

use super::textui::{self, ask, end_of_bottom, paint_colored};
use crate::files::Files;
use crate::highlight::{self, Class, Lang, State};
use crate::{console, fs, print, println, script, text};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The most `less` takes: longer files are cut here and say so.
const LIMIT: usize = 8 << 20;

const KEYS: &str = "q quit  Space next page  b previous  Enter line  / search  n again  g start  G end";

/// The screen rows of `text`: long lines wrap at `width` columns, tabs become spaces. With a language, also the
/// class of every character of the rows (classified line by line before wrapping).
fn wrap(text: &str, width: usize, lang: Lang) -> (Vec<Vec<char>>, Vec<Vec<Class>>) {
    let (mut rows, mut row_classes) = (Vec::new(), Vec::new());
    if text.is_empty() {
        return (rows, row_classes);
    }
    let colored = lang != Lang::Plain;
    let (mut state, mut classes, mut chars) = (State::default(), Vec::new(), Vec::new());
    for line in text.split('\n') {
        chars.clear();
        chars.extend(line.chars());
        if colored {
            highlight::classify(lang, &mut state, &chars, &mut classes);
        }
        let (mut row, mut row_class, mut column) = (Vec::new(), Vec::new(), 0);
        for (k, &c) in chars.iter().enumerate() {
            let next = textui::advance(column, c);
            if next > width {
                rows.push(core::mem::take(&mut row));
                row_classes.push(core::mem::take(&mut row_class));
                column = 0;
            }
            let before = row.len();
            if c == '\t' {
                let stop = textui::advance(column, c);
                row.extend(core::iter::repeat_n(' ', stop - column));
                column = stop;
            } else {
                row.push(textui::safe(c));
                column = textui::advance(column, c);
            }
            if colored {
                row_class.extend(core::iter::repeat_n(classes[k], row.len() - before));
            }
        }
        rows.push(row);
        row_classes.push(row_class);
    }
    if text.ends_with('\n') {
        rows.pop(); // the empty row after the last line end
        row_classes.pop();
    }
    if !colored {
        row_classes.clear();
    }
    (rows, row_classes)
}

struct Pager {
    name: String,
    rows: Vec<Vec<char>>,
    /// The classes of the characters of `rows` (empty: no colors).
    classes: Vec<Vec<Class>>,
    top: usize,
    room: usize,
    screen_rows: usize,
    search: String,
    message: String,
}

impl Pager {
    fn max_top(&self) -> usize {
        self.rows.len().saturating_sub(self.room)
    }

    fn paint(&self, prompt: Option<&str>) {
        let body: Vec<String> = (0..self.room)
            .map(|n| self.rows.get(self.top + n).map(|r| r.iter().collect()).unwrap_or_default())
            .collect();
        let shown = (self.top + self.room).min(self.rows.len());
        let percent = if self.rows.is_empty() { 100 } else { shown * 100 / self.rows.len() };
        let status = if self.rows.is_empty() {
            format!(" {}  (empty)", self.name)
        } else {
            let end = if shown >= self.rows.len() { "  (END)" } else { "" };
            format!(" {}  lines {}-{shown} of {}  {percent}%{end}", self.name, self.top + 1, self.rows.len())
        };
        let bottom = prompt.unwrap_or(if self.message.is_empty() { KEYS } else { &self.message });
        let cursor = match prompt {
            Some(p) => (end_of_bottom(p), self.screen_rows - 1),
            None => (0, self.screen_rows - 1),
        };
        let classes: Vec<Vec<Class>> = match self.classes.is_empty() {
            true => Vec::new(),
            false => (0..self.room).map(|n| self.classes.get(self.top + n).cloned().unwrap_or_default()).collect(),
        };
        paint_colored(&body, &classes, &status, bottom, cursor);
    }

    fn find_next(&mut self, from: usize) {
        let needle: Vec<char> = self.search.chars().collect();
        let count = self.rows.len();
        for step in 0..count {
            let row = (from + step) % count;
            if textui::find_in(&self.rows[row], &needle, 0).is_some() {
                self.top = row.min(self.max_top());
                self.message = if row < from { String::from("search wrapped around") } else { String::new() };
                return;
            }
        }
        self.message = format!("not found: {}", self.search);
    }

    fn ask_search(&mut self) {
        let Some(answer) = ask("/", "", &mut |b| self.paint(Some(b))) else { return };
        if !answer.is_empty() {
            self.search = answer;
        }
        if self.search.is_empty() {
            self.message = String::from("nothing to search for");
        } else {
            self.find_next(self.top + 1);
        }
    }

    /// Runs until q; `ends_at_end` is `more`.
    fn run(&mut self, ends_at_end: bool) {
        loop {
            self.paint(None);
            let c = textui::key();
            self.message.clear();
            let at_end = self.top >= self.max_top();
            match c {
                'q' | 'Q' | '\x03' => return,
                ' ' | 'f' | text::PAGE_DOWN | '\r' | '\n' | text::DOWN | 'j' if at_end && ends_at_end => return,
                ' ' | 'f' | text::PAGE_DOWN => {
                    self.top = (self.top + self.room.saturating_sub(1).max(1)).min(self.max_top())
                }
                '\r' | '\n' | text::DOWN | 'j' => self.top = (self.top + 1).min(self.max_top()),
                'b' | text::PAGE_UP => self.top = self.top.saturating_sub(self.room.saturating_sub(1).max(1)),
                text::UP | 'k' => self.top = self.top.saturating_sub(1),
                'g' | text::HOME => self.top = 0,
                'G' | text::END => self.top = self.max_top(),
                '/' => self.ask_search(),
                'n' if !self.search.is_empty() => self.find_next(self.top + 1),
                'h' | 'H' => self.message = String::from(KEYS),
                _ => {}
            }
        }
    }
}

/// Shows `text` (named `name` in the status line) on the text console; on a desktop terminal it is printed.
pub fn show(command: &str, name: &str, text: &str, note: &str) {
    if console::capturing() {
        print!("{text}");
        if !text.ends_with('\n') {
            print!("\n");
        }
        return;
    }
    let Some((screen_rows, cols)) = textui::available(command) else { return };
    // a pipe's text has no file type; a file is highlighted by its name
    let lang = if highlight::enabled() && name != "(input)" { highlight::lang_for(name) } else { Lang::Plain };
    let (rows, classes) = wrap(text, cols - 1, lang);
    let mut pager = Pager {
        name: String::from(name),
        rows,
        classes,
        top: 0,
        room: screen_rows - 2,
        screen_rows,
        search: String::new(),
        message: String::from(note),
    };
    pager.run(command == "more");
    textui::leave();
}

/// The first `LIMIT` bytes of a file (never the whole of a huge one) and whether more follows.
fn read_head(files: &mut Files, path: &str, size: u64) -> Result<(Vec<u8>, bool), &'static str> {
    let len = size.min(LIMIT as u64) as usize;
    let mut data = alloc::vec![0u8; len];
    let mut done = 0;
    while done < len {
        let n = files.read_at(path, done as u64, &mut data[done..])?;
        if n == 0 {
            break;
        }
        done += n;
    }
    data.truncate(done);
    Ok((data, size > LIMIT as u64))
}

/// `less <file>` and `more <file>`.
pub fn pager(command: &str, args: &str, files: &mut Files) {
    let words = crate::pipe::words(args);
    let [path] = words.as_slice() else {
        println!("usage: {command} <file>   (also: <command> | {command})");
        return script::fail();
    };
    let loaded = match files.stat(path) {
        Ok(entry) if matches!(entry.kind, fs::Kind::Directory) => Err(format!("{path} is a folder")),
        Ok(entry) => read_head(files, path, entry.size).map_err(|e| format!("{path}: {e}")),
        Err(e) => Err(format!("{path}: {e}")),
    };
    match loaded {
        Ok((data, cut)) => {
            let note = if cut { format!("only the first {} MiB are shown", LIMIT >> 20) } else { String::new() };
            show(command, path, &console::text_from_bytes(&data), &note);
        }
        Err(e) => {
            println!("{command}: {e}");
            script::fail();
        }
    }
}
