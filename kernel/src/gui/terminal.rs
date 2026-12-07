//! The terminal window's contents. It consumes what the console prints, so it
//! shows exactly what the shell does.

use super::draw::{Canvas, Rect};
use crate::text;
use alloc::collections::VecDeque;
use alloc::vec::Vec;

const KEEP_LINES: usize = 500;
const MAX_LINE: usize = 1024;
const MARKS: usize = 3; // combining marks kept per character
/// The second column of a wide character.
const CONTINUED: char = '\0';

/// One column: a character and its combining marks ('\0': none).
#[derive(Clone, Copy)]
struct Cell {
    c: char,
    marks: [char; MARKS],
}

pub struct Terminal {
    lines: VecDeque<Vec<Cell>>, // never empty
}

/// Splits a line into rows of `columns`, not cutting wide characters.
fn wrap(mut line: &[Cell], columns: usize) -> Vec<&[Cell]> {
    let mut rows = Vec::new();
    while line.len() > columns {
        let split = if line[columns].c == CONTINUED && columns > 1 { columns - 1 } else { columns };
        rows.push(&line[..split]);
        line = &line[split..];
    }
    rows.push(line);
    rows
}

impl Terminal {
    pub fn new() -> Terminal {
        Terminal { lines: VecDeque::from([Vec::new()]) }
    }

    pub fn feed(&mut self, c: char) {
        match c {
            '\n' => self.lines.push_back(Vec::new()),
            // one column
            '\x08' => {
                if let Some(line) = self.lines.back_mut() {
                    line.pop();
                }
            }
            '\x0C' => {
                self.lines.clear();
                self.lines.push_back(Vec::new());
            }
            c => {
                let width = text::cells(c);
                if width > 0 && self.lines.back().is_some_and(|line| line.len() + width > MAX_LINE) {
                    self.lines.push_back(Vec::new());
                }
                let Some(line) = self.lines.back_mut() else { return };
                if width == 0 {
                    if let Some(mark) = line
                        .iter_mut()
                        .rev()
                        .find(|cell| cell.c != CONTINUED)
                        .and_then(|cell| cell.marks.iter_mut().find(|m| **m == '\0'))
                    {
                        *mark = c;
                    }
                } else {
                    line.push(Cell { c, marks: ['\0'; MARKS] });
                    if width == 2 {
                        line.push(Cell { c: CONTINUED, marks: ['\0'; MARKS] });
                    }
                }
            }
        }
        while self.lines.len() > KEEP_LINES {
            self.lines.pop_front();
        }
    }

    /// The newest rows that fit, long lines wrapped, with a cursor.
    pub fn draw(&self, canvas: &mut Canvas, area: Rect) {
        canvas.fill(area, 0x101010);
        let (columns, rows) = (((area.w - 8) / 8).max(1) as usize, ((area.h - 4) / 16).max(1) as usize);
        let mut shown: Vec<&[Cell]> = Vec::new(); // newest first
        for (n, line) in self.lines.iter().rev().enumerate() {
            let wrapped = wrap(line, columns);
            if n == 0 && wrapped.last().is_some_and(|row| row.len() == columns) {
                shown.push(&[]); // the cursor wrapped
            }
            shown.extend(wrapped.into_iter().rev());
            if shown.len() >= rows {
                break;
            }
        }
        shown.truncate(rows);
        for (n, row) in shown.iter().rev().enumerate() {
            let characters = row
                .iter()
                .filter(|cell| cell.c != CONTINUED)
                .flat_map(|cell| core::iter::once(cell.c).chain(cell.marks.into_iter().take_while(|&m| m != '\0')));
            canvas.text(area.x + 4, area.y + 2 + n as i32 * 16, characters, columns as i32, 0xD0D0D0);
        }
        if let Some(newest) = shown.first() {
            let (x, y) = (area.x + 4 + newest.len() as i32 * 8, area.y + 2 + shown.len() as i32 * 16);
            canvas.fill(Rect::new(x, y - 3, 8, 2), 0x55FF55);
        }
    }
}
