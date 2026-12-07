//! The text viewer and editor. A file that is not plain UTF-8 text can only be looked at.

use super::draw::{BLACK, Canvas, Rect, WHITE};
use super::explorer::{BAR, ROW, buttons, list_area, visible_rows};
use crate::files::Files;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub(super) const VIEW_LIMIT: u64 = 256 * 1024;

/// A text file, shown and edited. A file that is not plain UTF-8 text can only be looked at.
pub struct Viewer {
    pub name: String,
    path: String,
    lines: Vec<Vec<char>>,
    scroll: usize,
    row: usize,
    column: usize,
    editable: bool,
    pub modified: bool,
    crlf: bool,
    final_newline: bool,
    status: String,
}

impl Viewer {
    pub(super) fn new(name: String, path: String, data: &[u8]) -> Viewer {
        let (text, editable) = match core::str::from_utf8(data) {
            Ok(t) if !t.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) => (String::from(t), true),
            _ => (String::from_utf8_lossy(data).into_owned(), false),
        };
        let crlf = text.contains("\r\n");
        let final_newline = text.ends_with('\n');
        let mut lines: Vec<Vec<char>> = text
            .lines()
            .map(|line| line.chars().map(|c| if !editable && c.is_control() { '.' } else { c }).collect())
            .collect();
        if lines.is_empty() {
            lines.push(Vec::new());
        }
        Viewer {
            name,
            path,
            lines,
            scroll: 0,
            row: 0,
            column: 0,
            editable,
            modified: false,
            crlf,
            final_newline: final_newline || data.is_empty(),
            status: String::new(),
        }
    }

    pub fn scroll(&mut self, area: Rect, down: bool) {
        let page = visible_rows(area) - 1;
        if !down {
            self.scroll = self.scroll.saturating_sub(page);
        } else if self.scroll + page < self.lines.len() {
            self.scroll += page;
        }
    }

    fn save_button(area: Rect) -> Rect {
        Rect::new(area.x + 4, area.y + 3, 48, 20)
    }

    pub fn click(&mut self, files: &mut Files, area: Rect, x: i32, y: i32) {
        let [_, _, previous, next] = buttons(area);
        if previous.contains(x, y) || next.contains(x, y) {
            self.scroll(area, next.contains(x, y));
        } else if self.editable && Self::save_button(area).contains(x, y) {
            self.save(files);
        } else if list_area(area).contains(x, y) {
            let list = list_area(area);
            self.row = (self.scroll + ((y - list.y) / ROW) as usize).min(self.lines.len() - 1);
            self.column = (((x - list.x - 4) / 8).max(0) as usize).min(self.lines[self.row].len());
        }
    }

    pub fn save(&mut self, files: &mut Files) {
        if !self.editable {
            return;
        }
        let newline = if self.crlf { "\r\n" } else { "\n" };
        let mut text = String::new();
        for (n, line) in self.lines.iter().enumerate() {
            text.extend(line.iter());
            if n + 1 < self.lines.len() || self.final_newline {
                text.push_str(newline);
            }
        }
        match files.write(&self.path, text.as_bytes()) {
            Ok(()) => {
                self.modified = false;
                self.status = format!("saved {} bytes", text.len());
            }
            Err(e) => self.status = format!("not saved: {e}"),
        }
    }

    /// A typed key (a character or one of the cursor keys). Ctrl+S is `\x13`.
    pub fn key(&mut self, files: &mut Files, area: Rect, c: char) {
        use crate::text::{DELETE, DOWN, END, HOME, LEFT, RIGHT, UP};
        if !self.editable {
            if c == ' ' || c == '\x08' {
                self.scroll(area, c == ' ');
            }
            return;
        }
        self.status.clear();
        let len = |lines: &Vec<Vec<char>>, row: usize| lines[row].len();
        match c {
            '\x13' => self.save(files),
            UP if self.row > 0 => {
                self.row -= 1;
                self.column = self.column.min(len(&self.lines, self.row));
            }
            DOWN if self.row + 1 < self.lines.len() => {
                self.row += 1;
                self.column = self.column.min(len(&self.lines, self.row));
            }
            HOME => self.column = 0,
            END => self.column = len(&self.lines, self.row),
            LEFT if self.column > 0 => self.column -= 1,
            LEFT if self.row > 0 => {
                self.row -= 1;
                self.column = len(&self.lines, self.row);
            }
            RIGHT if self.column < len(&self.lines, self.row) => self.column += 1,
            RIGHT if self.row + 1 < self.lines.len() => {
                self.row += 1;
                self.column = 0;
            }
            '\r' | '\n' => {
                let rest = self.lines[self.row].split_off(self.column);
                self.lines.insert(self.row + 1, rest);
                self.row += 1;
                self.column = 0;
                self.modified = true;
            }
            '\x08' | '\x7F' => {
                if self.column > 0 {
                    self.column -= 1;
                    self.lines[self.row].remove(self.column);
                    self.modified = true;
                } else if self.row > 0 {
                    let line = self.lines.remove(self.row);
                    self.row -= 1;
                    self.column = len(&self.lines, self.row);
                    self.lines[self.row].extend(line);
                    self.modified = true;
                }
            }
            DELETE => {
                if self.column < len(&self.lines, self.row) {
                    self.lines[self.row].remove(self.column);
                    self.modified = true;
                } else if self.row + 1 < self.lines.len() {
                    let next = self.lines.remove(self.row + 1);
                    self.lines[self.row].extend(next);
                    self.modified = true;
                }
            }
            c if !c.is_control() && !('\u{E000}'..='\u{F8FF}').contains(&c) && self.lines[self.row].len() < 4000 => {
                self.lines[self.row].insert(self.column, c);
                self.column += 1;
                self.modified = true;
            }
            _ => {}
        }
        // keep the cursor in view
        let page = visible_rows(area);
        if self.row < self.scroll {
            self.scroll = self.row;
        } else if self.row >= self.scroll + page {
            self.scroll = self.row + 1 - page;
        }
    }

    pub fn draw(&self, canvas: &mut Canvas, area: Rect, focus: bool) {
        canvas.fill(area, WHITE);
        canvas.fill(Rect::new(area.x, area.y, area.w, BAR), 0xD8D8D8);
        let [_, _, previous, next] = buttons(area);
        canvas.glyph_button(previous, '↑');
        canvas.glyph_button(next, '↓');
        let mut left = area.x + 4;
        if self.editable {
            canvas.button(Self::save_button(area), "Save", if self.modified { 0xF0D890 } else { 0xE0E0E0 });
            left += 56;
        }
        let position = if !self.status.is_empty() {
            self.status.clone()
        } else if self.editable {
            format!("line {}, column {}{}", self.row + 1, self.column + 1, if self.modified { " *" } else { "" })
        } else {
            format!("read only, line {} of {}", (self.scroll + 1).min(self.lines.len()), self.lines.len())
        };
        canvas.label(left, area.y + 5, &position, (area.w - 64 - (left - area.x)) / 8, BLACK);
        let list = list_area(area);
        for (row, line) in self.lines.iter().skip(self.scroll).take((list.h / ROW) as usize).enumerate() {
            let y = list.y + row as i32 * ROW;
            canvas.text(
                list.x + 4,
                y + 1,
                line.iter().map(|&c| if c == '\t' { ' ' } else { c }),
                (list.w - 8) / 8,
                BLACK,
            );
        }
        if self.editable && focus && (self.scroll..self.scroll + (list.h / ROW) as usize).contains(&self.row) {
            let y = list.y + (self.row - self.scroll) as i32 * ROW;
            canvas.fill(Rect::new(list.x + 4 + self.column as i32 * 8, y, 2, ROW), 0x1030C0);
        }
    }
}
