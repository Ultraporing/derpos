//! A modal message box: errors of the desktop (a mount that failed, an encrypted volume) are shown here.

use super::caption::{self, Glyph};
use super::draw::{BLACK, Canvas, Rect, WHITE};
use alloc::string::String;
use alloc::vec::Vec;

const COLUMNS: usize = 46;
const WIDTH: i32 = COLUMNS as i32 * 8 + 24;

pub struct MessageBox {
    title: String,
    lines: Vec<String>,
}

impl MessageBox {
    pub fn new(title: &str, text: &str) -> MessageBox {
        let mut lines = Vec::new();
        let mut line = String::new();
        for word in text.split_whitespace() {
            let width = line.chars().count() + word.chars().count() + 1;
            if !line.is_empty() && width > COLUMNS {
                lines.push(core::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        lines.push(line);
        lines.truncate(8);
        MessageBox { title: String::from(title), lines }
    }

    fn frame(&self, screen: (i32, i32)) -> Rect {
        let h = 22 + 16 + self.lines.len() as i32 * 18 + 56;
        Rect::new((screen.0 - WIDTH) / 2, (screen.1 - h) / 3, WIDTH, h)
    }

    fn ok(&self, screen: (i32, i32)) -> Rect {
        let f = self.frame(screen);
        Rect::new(f.x + (f.w - 80) / 2, f.y + f.h - 40, 80, 26)
    }

    fn close(&self, screen: (i32, i32)) -> Rect {
        let f = self.frame(screen);
        Rect::new(f.x + f.w - 22, f.y + 4, caption::SIZE, caption::SIZE)
    }

    /// Did the click hit OK or the close button?
    pub fn press(&self, screen: (i32, i32), x: i32, y: i32) -> bool {
        self.ok(screen).contains(x, y) || self.close(screen).contains(x, y)
    }

    pub fn draw(&self, canvas: &mut Canvas, pointer: (i32, i32), pressed: bool) {
        let screen = (canvas.width, canvas.height);
        let f = self.frame(screen);
        canvas.fill(Rect::new(f.x + 4, f.y + 4, f.w, f.h), 0x303030);
        canvas.fill(f, super::theme::palette().window);
        canvas.frame(f, 0x202020);
        canvas.fill(Rect::new(f.x + 2, f.y + 2, f.w - 4, 22), 0xA02020);
        canvas.label(f.x + 8, f.y + 5, &self.title, (f.w - 40) / 8, WHITE);
        caption::button(canvas, self.close(screen), Glyph::Close, super::theme::palette().close);
        for (n, line) in self.lines.iter().enumerate() {
            canvas.label(f.x + 12, f.y + 38 + n as i32 * 18, line, COLUMNS as i32, BLACK);
        }
        let ok = self.ok(screen);
        let hover = ok.contains(pointer.0, pointer.1);
        let theme = super::theme::palette();
        canvas.button(ok, "OK", if hover && pressed { theme.face_on } else { theme.button });
    }
}
