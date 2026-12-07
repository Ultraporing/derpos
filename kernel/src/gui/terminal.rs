//! The terminal window's contents. It consumes what the console prints, so it
//! shows exactly what the shell does.

use super::draw::{Canvas, Rect};
use super::scrollback::{self, BAR};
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
    /// Rows the view is scrolled up from the end.
    pub back: usize,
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
        Terminal { lines: VecDeque::from([Vec::new()]), back: 0 }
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

    /// Columns and rows that fit; the scroll bar's room is always kept free, so that text does not rewrap.
    fn size(area: Rect) -> (usize, usize) {
        (((area.w - 8 - BAR) / 8).max(1) as usize, ((area.h - 4) / 16).max(1) as usize)
    }

    /// All rows, long lines wrapped; one more when the cursor has wrapped.
    fn wrapped(&self, columns: usize) -> Vec<&[Cell]> {
        let mut all: Vec<&[Cell]> = self.lines.iter().flat_map(|line| wrap(line, columns)).collect();
        if all.last().is_some_and(|row| row.len() == columns) {
            all.push(&[]);
        }
        all
    }

    /// How far up one can scroll.
    fn limit(&self, area: Rect) -> usize {
        let (columns, rows) = Self::size(area);
        self.wrapped(columns).len().saturating_sub(rows)
    }

    /// Positive: towards older lines.
    pub fn scroll(&mut self, rows: i32, area: Rect) {
        self.back = self.back.saturating_add_signed(rows as isize).min(self.limit(area));
    }

    /// Shows the place `share` of `of` from the top.
    pub fn scroll_to(&mut self, share: i64, of: i64, area: Rect) {
        let limit = self.limit(area) as i64;
        self.back = (limit - limit * share.clamp(0, of) / of) as usize;
    }

    /// The rows in view, with a cursor at the end and a scroll bar when there is more than fits.
    pub fn draw(&self, canvas: &mut Canvas, area: Rect) {
        canvas.fill(area, 0x101010);
        let (columns, rows) = Self::size(area);
        let all = self.wrapped(columns);
        let back = self.back.min(all.len().saturating_sub(rows));
        let end = all.len() - back;
        let shown = &all[end.saturating_sub(rows)..end];
        for (n, row) in shown.iter().enumerate() {
            let characters = row
                .iter()
                .filter(|cell| cell.c != CONTINUED)
                .flat_map(|cell| core::iter::once(cell.c).chain(cell.marks.into_iter().take_while(|&m| m != '\0')));
            canvas.text(area.x + 4, area.y + 2 + n as i32 * 16, characters, columns as i32, 0xD0D0D0);
        }
        if let Some(newest) = shown.last().filter(|_| back == 0) {
            let (x, y) = (area.x + 4 + newest.len() as i32 * 8, area.y + 2 + shown.len() as i32 * 16);
            canvas.fill(Rect::new(x, y - 3, 8, 2), 0x55FF55);
        }
        if all.len() > rows {
            scrollback::draw_bar(canvas, area, all.len(), rows, back);
        }
    }
}
