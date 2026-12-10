//! The terminal window's contents. It consumes what the console prints, so it
//! shows exactly what the shell does.

use super::draw::{Canvas, Rect};
use super::widgets::{BAR_WIDTH as BAR, Scrollbar, View};
use crate::{console, text};
use alloc::collections::VecDeque;
use alloc::vec::Vec;

const KEEP_LINES: usize = 500;
const MAX_LINE: usize = 1024;
const MARKS: usize = 3; // combining marks kept per character
/// The second column of a wide character.
const CONTINUED: char = '\0';
/// The color of a cell that has no color of its own.
const DEFAULT: u8 = 255;
const TEXT: u32 = 0xD0D0D0;

/// One column: a character, its combining marks ('\0': none) and its color (`DEFAULT` or a palette index).
#[derive(Clone, Copy)]
struct Cell {
    c: char,
    marks: [char; MARKS],
    color: u8,
}

pub struct Terminal {
    lines: VecDeque<Vec<Cell>>, // never empty
    /// The color of what is printed now (`console::COLOR_BASE` marks change it).
    pen: u8,
    /// Rows the view is scrolled up from the end.
    pub back: usize,
    bar: Scrollbar,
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
        Terminal { lines: VecDeque::from([Vec::new()]), pen: DEFAULT, back: 0, bar: Scrollbar::new() }
    }

    pub fn feed(&mut self, c: char) {
        let mark = (c as u32).wrapping_sub(console::COLOR_BASE);
        if c as u32 == console::COLOR_RESET || mark < 16 {
            self.pen = if mark < 16 { mark as u8 } else { DEFAULT };
            return;
        }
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
                    line.push(Cell { c, marks: ['\0'; MARKS], color: self.pen });
                    if width == 2 {
                        line.push(Cell { c: CONTINUED, marks: ['\0'; MARKS], color: self.pen });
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

    /// Columns and rows of text that fit (the size of the terminal's screen for its shell and programs).
    pub fn cells(area: Rect) -> (usize, usize) {
        Self::size(area)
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

    /// The scroll bar's view: all rows, the rows that fit, the first row in view.
    pub(super) fn view(&self, area: Rect) -> View {
        let (columns, rows) = Self::size(area);
        let total = self.wrapped(columns).len();
        View::new(total, rows, total.saturating_sub(rows).saturating_sub(self.back))
    }

    /// Shows the row `top` (counted from the oldest) at the top.
    fn show_from(&mut self, top: usize, area: Rect) {
        self.back = self.limit(area).saturating_sub(top);
    }

    /// A press on the bar (arrows, track, thumb): true if the point was on it.
    pub fn press_bar(&mut self, area: Rect, x: i32, y: i32) -> bool {
        let view = self.view(area);
        match self.bar.press(Scrollbar::window_edge(area), view, x, y) {
            Some(top) => {
                self.show_from(top, area);
                true
            }
            None => false,
        }
    }

    /// The pointer moved while the thumb is held.
    pub fn drag_bar(&mut self, area: Rect, y: i32) -> bool {
        let Some(top) = self.bar.drag(Scrollbar::window_edge(area), self.view(area), y) else { return false };
        self.show_from(top, area);
        true
    }

    pub fn release_bar(&mut self) {
        self.bar.release();
    }

    /// The rows in view, with a cursor at the end and a scroll bar when there is more than fits.
    pub fn draw(&self, canvas: &mut Canvas, area: Rect, pointer: (i32, i32)) {
        canvas.fill(area, 0x101010);
        let (columns, rows) = Self::size(area);
        let all = self.wrapped(columns);
        let back = self.back.min(all.len().saturating_sub(rows));
        let end = all.len() - back;
        let shown = &all[end.saturating_sub(rows)..end];
        for (n, row) in shown.iter().enumerate() {
            // runs of one color each
            let mut start = 0;
            while start < row.len() {
                let color = row[start].color;
                let end = row[start..].iter().position(|cell| cell.color != color).map_or(row.len(), |k| start + k);
                let characters = row[start..end]
                    .iter()
                    .filter(|cell| cell.c != CONTINUED)
                    .flat_map(|cell| core::iter::once(cell.c).chain(cell.marks.into_iter().take_while(|&m| m != '\0')));
                let rgb = crate::highlight::PALETTE.get(color as usize).copied().unwrap_or(TEXT);
                let (x, y) = (area.x + 4 + start as i32 * 8, area.y + 2 + n as i32 * 16);
                canvas.text(x, y, characters, (columns - start) as i32, rgb);
                start = end;
            }
        }
        if let Some(newest) = shown.last().filter(|_| back == 0) {
            let (x, y) = (area.x + 4 + newest.len() as i32 * 8, area.y + 2 + shown.len() as i32 * 16);
            canvas.fill(Rect::new(x, y - 3, 8, 2), 0x55FF55);
        }
        let view = View::new(all.len(), rows, all.len().saturating_sub(rows).saturating_sub(back));
        if view.scrollable() {
            self.bar.draw(canvas, Scrollbar::window_edge(area), view, pointer);
        }
    }
}
