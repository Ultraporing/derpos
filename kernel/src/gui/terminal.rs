//! The terminal window's contents. It consumes the console's byte stream, so it
//! shows exactly what the shell prints (CP437).

use super::draw::{Canvas, Rect};
use alloc::collections::VecDeque;
use alloc::vec::Vec;

const KEEP_LINES: usize = 500;
const MAX_LINE: usize = 1024;

pub struct Terminal {
    lines: VecDeque<Vec<u8>>, // never empty
}

impl Terminal {
    pub fn new() -> Terminal {
        Terminal { lines: VecDeque::from([Vec::new()]) }
    }

    pub fn feed(&mut self, byte: u8) {
        match byte {
            b'\n' => self.lines.push_back(Vec::new()),
            8 => {
                if let Some(line) = self.lines.back_mut() {
                    line.pop();
                }
            }
            0x0C => {
                self.lines.clear();
                self.lines.push_back(Vec::new());
            }
            c => {
                if self.lines.back().is_some_and(|line| line.len() >= MAX_LINE) {
                    self.lines.push_back(Vec::new());
                }
                if let Some(line) = self.lines.back_mut() {
                    line.push(c);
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
        let mut shown: Vec<&[u8]> = Vec::new(); // newest first
        for (n, line) in self.lines.iter().rev().enumerate() {
            if n == 0 && line.len() % columns == 0 {
                shown.push(&[]); // an empty line, or the cursor wrapped
            }
            if line.is_empty() {
                if n > 0 {
                    shown.push(&[]);
                }
            } else {
                shown.extend(line.chunks(columns).rev());
            }
            if shown.len() >= rows {
                break;
            }
        }
        shown.truncate(rows);
        for (n, row) in shown.iter().rev().enumerate() {
            canvas.text(area.x + 4, area.y + 2 + n as i32 * 16, row.iter().copied(), columns as i32, 0xD0D0D0);
        }
        if let Some(newest) = shown.first() {
            let (x, y) = (area.x + 4 + newest.len() as i32 * 8, area.y + 2 + shown.len() as i32 * 16);
            canvas.fill(Rect::new(x, y - 3, 8, 2), 0x55FF55);
        }
    }
}
