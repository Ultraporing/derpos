//! The editor and the clipboard. There is no selection: Ctrl+C and Ctrl+X take the line the cursor is in, Ctrl+V
//! inserts the clipboard's text at the cursor.

use super::Viewer;
use crate::clipboard;
use alloc::string::String;
use alloc::vec::Vec;

/// The longest line and the most lines a paste may make.
const COLUMNS: usize = 4000;
const LINES: usize = 100_000;

impl Viewer {
    pub(super) fn copy_line(&self) {
        if let Some(line) = self.lines.get(self.row) {
            clipboard::set(line.iter().collect::<String>() + "\n");
        }
    }

    pub(super) fn cut_line(&mut self) {
        self.copy_line();
        if self.lines.len() > 1 {
            self.lines.remove(self.row);
            self.row = self.row.min(self.lines.len() - 1);
        } else {
            self.lines[0].clear();
        }
        self.column = 0;
        self.modified = true;
    }

    pub(super) fn paste(&mut self) {
        let Some(text) = clipboard::get() else { return };
        let rest = self.lines[self.row].split_off(self.column);
        for c in text.chars() {
            if c == '\n' && self.lines.len() < LINES {
                self.row += 1;
                self.lines.insert(self.row, Vec::new());
            } else if (c == '\t' || !c.is_control()) && self.lines[self.row].len() < COLUMNS {
                self.lines[self.row].push(c);
            }
        }
        self.column = self.lines[self.row].len();
        self.lines[self.row].extend(rest);
        self.modified = true;
    }
}
