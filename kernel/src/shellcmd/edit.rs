//! `edit <file>`: a small full-screen text editor in the style of nano (docs/edit.md). Cursor keys, Home/End,
//! PgUp/PgDn, typing, Backspace, Delete, Enter, Ctrl+S save, Ctrl+O save as, Ctrl+W search, Ctrl+G help, Ctrl+X exit.
//! The file is read whole (at most 1 MiB), changed in memory and written back whole by Ctrl+S. A file that is not
//! plain UTF-8 text can only be looked at; a read-only volume is never written.

use super::textui::{self, ask, column, end_of_bottom, find_in, key, paint, paint_colored};
use crate::files::Files;
use crate::highlight::{self, Class, Lang, State};
use crate::{fs, println, script, text};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

/// The largest file `edit` takes.
pub const LIMIT: usize = 1 << 20;

const KEYS: &str = "^S Save  ^O Save As  ^X Exit  ^W Search  ^G Help";

const HELP: &[&str] = &[
    "edit: keys",
    "",
    "  Arrows, Home, End, PgUp, PgDn   move (Ctrl+A is Home, Ctrl+E is End)",
    "  Enter, Backspace, Delete, Tab   split a line, delete before, delete at, insert a tab",
    "  Ctrl+S                          save the file",
    "  Ctrl+O                          save under another name (Save As)",
    "  Ctrl+W                          search (Enter on an empty line searches the last text again)",
    "  Ctrl+X                          exit; unsaved changes are asked about first",
    "  Ctrl+G                          this help",
    "",
    "  A read-only volume is not written (mount <volume> -w first).",
    "  A file that is not plain UTF-8 text, or larger than 1 MiB, cannot be edited.",
];

struct Editor {
    name: String,
    lines: Vec<Vec<char>>,
    row: usize,
    col: usize,
    /// The display column the cursor keeps while it moves over short lines.
    want: usize,
    top: usize,
    left: usize,
    rows: usize,
    cols: usize,
    crlf: bool,
    final_newline: bool,
    was_empty: bool,
    editable: bool,
    modified: bool,
    bytes: usize,
    message: String,
    search: String,
    /// Highlighting: the state at the start of each line, as far as it is known (cut back by every change).
    starts: RefCell<Vec<State>>,
}

impl Editor {
    fn new(name: &str, data: &[u8], rows: usize, cols: usize) -> Editor {
        let (text, editable) = match core::str::from_utf8(data) {
            Ok(t) => (String::from(t), true),
            Err(_) => (String::from_utf8_lossy(data).into_owned(), false),
        };
        let (breaks, crlf_breaks) = (text.matches('\n').count(), text.matches("\r\n").count());
        let crlf = crlf_breaks > 0 && crlf_breaks == breaks;
        let final_newline = text.is_empty() || text.ends_with('\n');
        let body = text.strip_suffix('\n').unwrap_or(&text);
        let lines: Vec<Vec<char>> =
            body.split('\n').map(|l| l.strip_suffix('\r').filter(|_| crlf).unwrap_or(l).chars().collect()).collect();
        let plain = lines.iter().flatten().all(|&c| c == '\t' || !c.is_control());
        Editor {
            name: String::from(name),
            lines,
            row: 0,
            col: 0,
            want: 0,
            top: 0,
            left: 0,
            rows,
            cols,
            crlf,
            final_newline,
            was_empty: data.is_empty(),
            editable: editable && plain,
            modified: false,
            bytes: data.len(),
            message: String::new(),
            search: String::new(),
            starts: RefCell::new(alloc::vec![State::default()]),
        }
    }

    fn room(&self) -> usize {
        self.rows - 2
    }

    fn line_len(&self) -> usize {
        self.lines[self.row].len()
    }

    /// Keeps the cursor on the screen.
    fn scroll_to_cursor(&mut self) {
        if self.row < self.top {
            self.top = self.row;
        } else if self.row >= self.top + self.room() {
            self.top = self.row + 1 - self.room();
        }
        let (at, width) = (column(&self.lines[self.row], self.col), self.cols - 1);
        if at < self.left {
            self.left = at;
        } else if at >= self.left + width {
            self.left = at + 1 - width;
        }
    }

    /// Line `row` changed: the highlighting states after it are not known any more.
    fn changed(&self, row: usize) {
        self.starts.borrow_mut().truncate(row + 1);
    }

    /// The classes of the lines `top..top + count` (empty without colors). The states up to there are kept, so
    /// a key costs the lines from the change to the screen, not the whole file.
    fn classes(&self, count: usize) -> Vec<Vec<Class>> {
        let lang = highlight::lang_for(&self.name);
        if lang == Lang::Plain || !highlight::enabled() {
            return Vec::new();
        }
        let mut starts = self.starts.borrow_mut();
        let mut scratch = Vec::new();
        let end = (self.top + count).min(self.lines.len());
        while starts.len() <= end {
            let row = starts.len() - 1;
            let mut state = starts[row];
            highlight::classify(lang, &mut state, self.lines.get(row).map_or(&[], Vec::as_slice), &mut scratch);
            starts.push(state);
        }
        (self.top..end)
            .map(|row| {
                let mut out = Vec::new();
                highlight::classify(lang, &mut starts[row].clone(), &self.lines[row], &mut out);
                out
            })
            .collect()
    }

    /// Draws the screen; with `prompt` the cursor is at the end of that bottom line.
    fn paint(&self, prompt: Option<&str>) {
        let width = self.cols - 1;
        let classes = self.classes(self.room());
        let mut colors = Vec::new();
        let body: Vec<String> = (0..self.room())
            .map(|n| {
                let Some(line) = self.lines.get(self.top + n) else { return String::new() };
                let (text, shown) =
                    textui::window_classes(line, classes.get(n).map_or(&[], Vec::as_slice), self.left, width);
                colors.push(shown);
                text
            })
            .collect();
        if classes.is_empty() {
            colors.clear();
        }
        let flags = format!(
            "{}{}",
            if self.modified { " [modified]" } else { "" },
            if self.editable { "" } else { " [view only]" }
        );
        let at = column(&self.lines[self.row], self.col) + 1;
        let status = format!(" {}{flags}  line {}:{at}  ({} lines)", self.name, self.row + 1, self.lines.len());
        let bottom = prompt.unwrap_or(if self.message.is_empty() { KEYS } else { &self.message });
        let cursor = match prompt {
            Some(p) => (end_of_bottom(p), self.rows - 1),
            None => (column(&self.lines[self.row], self.col).saturating_sub(self.left), self.row - self.top),
        };
        paint_colored(&body, &colors, &status, bottom, cursor);
    }

    fn say(&mut self, text: impl Into<String>) {
        self.message = text.into();
    }

    fn place(&mut self, row: usize, col: usize) {
        self.row = row.min(self.lines.len() - 1);
        self.col = col.min(self.line_len());
        self.want = column(&self.lines[self.row], self.col);
    }

    /// Up and down keep the display column.
    fn vertical(&mut self, row: usize) {
        self.row = row.min(self.lines.len() - 1);
        let line = &self.lines[self.row];
        self.col = (0..=line.len()).find(|&i| column(line, i) >= self.want).unwrap_or(line.len());
    }

    fn insert(&mut self, c: char) {
        if !self.editable {
            return self.say("this file can only be looked at (not plain UTF-8 text)");
        }
        if self.bytes + c.len_utf8() > LIMIT {
            return self.say("the file would be larger than 1 MiB");
        }
        self.bytes += c.len_utf8();
        self.changed(self.row);
        self.lines[self.row].insert(self.col, c);
        self.place(self.row, self.col + 1);
        self.modified = true;
    }

    fn split(&mut self) {
        if !self.editable {
            return self.say("this file can only be looked at (not plain UTF-8 text)");
        }
        if self.bytes + 2 > LIMIT {
            return self.say("the file would be larger than 1 MiB");
        }
        self.bytes += 2;
        self.changed(self.row);
        let rest = self.lines[self.row].split_off(self.col);
        self.lines.insert(self.row + 1, rest);
        self.place(self.row + 1, 0);
        self.modified = true;
    }

    fn backspace(&mut self) {
        if !self.editable {
            return self.say("this file can only be looked at (not plain UTF-8 text)");
        }
        if self.col > 0 {
            self.changed(self.row);
            self.bytes = self.bytes.saturating_sub(self.lines[self.row].remove(self.col - 1).len_utf8());
            self.place(self.row, self.col - 1);
        } else if self.row > 0 {
            self.changed(self.row - 1);
            let line = self.lines.remove(self.row);
            let at = self.lines[self.row - 1].len();
            self.lines[self.row - 1].extend(line);
            self.bytes = self.bytes.saturating_sub(2);
            self.place(self.row - 1, at);
        } else {
            return;
        }
        self.modified = true;
    }

    fn delete(&mut self) {
        if self.col < self.line_len() {
            self.col += 1;
            self.backspace();
        } else if self.row + 1 < self.lines.len() {
            self.place(self.row + 1, 0);
            self.backspace();
        }
    }

    /// The bytes of the file as they are written.
    fn contents(&self) -> Vec<u8> {
        let mut out = String::new();
        let end = if self.crlf { "\r\n" } else { "\n" };
        for (n, line) in self.lines.iter().enumerate() {
            if n > 0 {
                out += end;
            }
            out.extend(line.iter());
        }
        if self.final_newline && !(self.was_empty && self.lines.len() == 1 && self.lines[0].is_empty()) {
            out += end;
        }
        out.into_bytes()
    }

    fn save(&mut self, files: &mut Files, path: &str) -> bool {
        if !self.editable {
            self.say("this file can only be looked at: not saved");
            return false;
        }
        match files.mounted_volume() {
            None => self.say("not saved: nothing mounted"),
            Some((volume, false)) => {
                let volume = String::from(volume);
                self.say(format!("not saved: {volume} is mounted read-only (mount {volume} -w)"));
            }
            Some(_) => {
                let data = self.contents();
                match files.write(path, &data) {
                    Ok(()) => {
                        self.say(format!("saved {path}: {} bytes", data.len()));
                        self.name = String::from(path);
                        self.modified = false;
                        self.was_empty = false;
                        return true;
                    }
                    Err(e) => self.say(format!("not saved: {e}")),
                }
            }
        }
        false
    }

    fn save_as(&mut self, files: &mut Files) {
        self.scroll_to_cursor();
        let Some(path) = ask("Save as: ", &self.name.clone(), &mut |b| self.paint(Some(b))) else {
            return self.say("cancelled");
        };
        let path = path.trim();
        if path.is_empty() {
            return self.say("cancelled");
        }
        if path != self.name && files.exists(path) && self.confirm("File exists. Overwrite? (y/n)") != Some(true) {
            return self.say("cancelled");
        }
        self.save(files, path);
    }

    /// y is true, n is false, Esc is `None`.
    fn confirm(&self, question: &str) -> Option<bool> {
        loop {
            self.paint(Some(question));
            match key() {
                'y' | 'Y' => return Some(true),
                'n' | 'N' => return Some(false),
                '\x1b' | '\x03' | '\x07' => return None,
                _ => {}
            }
        }
    }

    fn search_next(&mut self) {
        let needle: Vec<char> = self.search.chars().collect();
        let count = self.lines.len();
        for step in 0..=count {
            let row = (self.row + step) % count;
            let from = if step == 0 { self.col + 1 } else { 0 };
            if let Some(at) = find_in(&self.lines[row], &needle, from) {
                self.place(row, at);
                return self.say(if step == count { "search wrapped around" } else { "" });
            }
        }
        self.say(format!("not found: {}", self.search));
    }

    fn find(&mut self) {
        self.scroll_to_cursor();
        let last = self.search.clone();
        let Some(answer) = ask("Search: ", "", &mut |b| self.paint(Some(b))) else {
            return self.say("cancelled");
        };
        if !answer.is_empty() {
            self.search = answer;
        } else if last.is_empty() {
            return self.say("nothing to search for");
        }
        self.search_next();
    }

    fn help(&self) {
        let body: Vec<String> = HELP.iter().map(|l| String::from(*l)).collect();
        paint(&body, " edit help", "Press any key", (0, 0));
        key();
    }

    /// Ctrl+X: true if the editor ends.
    fn exit(&mut self, files: &mut Files) -> bool {
        if !self.modified || !self.editable {
            return true;
        }
        match self.confirm("Save changes? (y = save, n = discard, Esc = cancel)") {
            Some(true) => {
                let name = self.name.clone();
                if !self.save(files, &name) {
                    return false; // the message says why; n discards
                }
                true
            }
            Some(false) => true,
            None => {
                self.say("");
                false
            }
        }
    }

    /// Handles a key; true when the editor ends.
    fn handle(&mut self, files: &mut Files, c: char) -> bool {
        let page = (self.room() - 1).max(1);
        match c {
            text::UP if self.row > 0 => self.vertical(self.row - 1),
            text::DOWN => self.vertical(self.row + 1),
            text::LEFT if self.col > 0 => self.place(self.row, self.col - 1),
            text::LEFT if self.row > 0 => self.place(self.row - 1, usize::MAX),
            text::RIGHT if self.col < self.line_len() => self.place(self.row, self.col + 1),
            text::RIGHT if self.row + 1 < self.lines.len() => self.place(self.row + 1, 0),
            text::HOME | '\x01' => self.place(self.row, 0),
            text::END | '\x05' => self.place(self.row, usize::MAX),
            text::PAGE_UP => self.vertical(self.row.saturating_sub(page)),
            text::PAGE_DOWN => self.vertical(self.row + page),
            '\r' | '\n' => self.split(),
            '\x08' | '\x7F' => self.backspace(),
            text::DELETE => self.delete(),
            '\x13' => {
                let name = self.name.clone();
                self.save(files, &name);
            }
            '\x0F' => self.save_as(files),
            '\x17' => self.find(),
            '\x07' => {
                self.help();
                self.say("");
            }
            '\x18' => return self.exit(files),
            '\t' => self.insert('\t'),
            c if !c.is_control() && !('\u{E000}'..='\u{F8FF}').contains(&c) => self.insert(c),
            _ => {}
        }
        false
    }
}

fn usage() {
    println!("usage: edit <file>   (Ctrl+S saves, Ctrl+X exits, Ctrl+G shows the keys)");
    script::fail();
}

pub fn edit(args: &str, files: &mut Files) {
    let words = crate::pipe::words(args);
    let [path] = words.as_slice() else { return usage() };
    if path.starts_with('-') {
        return usage();
    }
    if files.mounted_name().is_none() {
        println!("edit: nothing mounted (mount <volume> first)");
        return script::fail();
    }
    let mut note = String::new();
    let (data, name) = match files.stat(path) {
        Ok(entry) if matches!(entry.kind, fs::Kind::Directory) => {
            println!("edit: {path} is a folder");
            return script::fail();
        }
        Ok(entry) if entry.size > LIMIT as u64 => {
            println!("edit: {path} is {} bytes; the limit is {LIMIT} (1 MiB)", entry.size);
            return script::fail();
        }
        Ok(_) => match files.read(path) {
            Ok(data) if data.len() <= LIMIT => (data, path.clone()),
            Ok(_) => {
                println!("edit: {path} is larger than 1 MiB");
                return script::fail();
            }
            Err(e) => {
                println!("edit: {path}: {e}");
                return script::fail();
            }
        },
        Err(_) => {
            note = String::from("new file");
            (Vec::new(), path.clone())
        }
    };
    let Some((rows, cols)) = textui::available("edit") else { return };
    let mut editor = Editor::new(&name, &data, rows, cols);
    if note.is_empty() && !editor.editable {
        note = String::from("not plain UTF-8 text: view only");
    }
    if let Some((volume, false)) = files.mounted_volume() {
        note = format!("{volume} is mounted read-only: saving needs mount {volume} -w");
    }
    editor.say(note);
    loop {
        editor.scroll_to_cursor();
        editor.paint(None);
        let c = key();
        editor.message.clear();
        if editor.handle(files, c) {
            break;
        }
    }
    textui::leave();
}
