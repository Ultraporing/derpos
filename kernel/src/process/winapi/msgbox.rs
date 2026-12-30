//! `MessageBox`: on the desktop a window of the program with a button for each answer, drawn by the kernel; the
//! calling thread waits until one is chosen. A 64 bit program waits in derpbase.dll, whose loop serves its other
//! windows meanwhile (`DerpBoxOpen`, `DerpBoxAnswer`). Without the desktop the text goes to the terminal and the call
//! takes the answer that changes nothing (No or Cancel where there is one).

use super::*;
use crate::gui::native;
use crate::gui::native_children as children;
use crate::gui::native_dialog;

const TEXT: u64 = 1024;
const CAPTION: u64 = 128;
const COLUMNS: usize = 60;
const LINES: usize = 16;
const BUTTON: (i32, i32) = (80, 26);
const BACKGROUND: u32 = 0xF0F0F0;
/// Width the icon takes beside the text.
const ICON: i32 = 44;
/// `DerpBoxOpen` gives the answer at once with this bit, instead of a window; no window handle has it, and it fits the
/// register of a 32 bit program.
const UNASKED: u64 = 1 << 31;
const WS_TABSTOP: u32 = 0x1_0000;
const WS_GROUP: u32 = 0x2_0000;
const VK_RETURN: u64 = 0x0D;
const VK_ESCAPE: u64 = 0x1B;

/// The buttons of a `MB_*` type, with their answers (`ID*`).
fn buttons(flags: u32) -> &'static [(&'static str, u64)] {
    match flags & 0xF {
        1 => &[("OK", 1), ("Cancel", 2)],
        2 => &[("Abort", 3), ("Retry", 4), ("Ignore", 5)],
        3 => &[("Yes", 6), ("No", 7), ("Cancel", 2)],
        4 => &[("Yes", 6), ("No", 7)],
        5 => &[("Retry", 4), ("Cancel", 2)],
        6 => &[("Cancel", 2), ("Try Again", 10), ("Continue", 11)],
        _ => &[("OK", 1)],
    }
}

/// What Escape and the close button answer: Cancel, or OK where it is the only button. Else they do nothing.
fn escape(buttons: &[(&str, u64)]) -> Option<u64> {
    buttons.iter().find(|b| b.1 == 2).or(buttons.first().filter(|_| buttons.len() == 1)).map(|b| b.1)
}

/// The answer without anyone to ask.
fn unasked(buttons: &[(&str, u64)]) -> u64 {
    buttons.iter().find(|b| b.1 == 7).map(|b| b.1).or(escape(buttons)).unwrap_or(buttons[0].1)
}

/// The text in lines of at most `COLUMNS` columns, broken at spaces where there are any.
fn lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for c in paragraph.chars().filter(|c| !c.is_control()) {
            line.push(c);
            if native::columns(line.chars()) > COLUMNS as i32 {
                let cut = line.rfind(' ').map_or(line.len() - c.len_utf8(), |at| at + 1);
                let rest = line.split_off(cut);
                lines.push(core::mem::replace(&mut line, rest));
            }
        }
        lines.push(line);
        if lines.len() >= LINES {
            break;
        }
    }
    lines.truncate(LINES);
    lines
}

/// The picture of `MB_ICONERROR` (1), `_QUESTION` (2), `_WARNING` (3) and `_INFORMATION` (4), 32 by 32 at (16, 16).
fn icon(w: &mut native::Native, which: u32) {
    let (color, mark) = match which {
        1 => (0xC02020, 'X'),
        2 => (0x2060C0, '?'),
        3 => (0xE0A000, '!'),
        _ => (0x2060C0, 'i'),
    };
    let context = w.context;
    if which == 3 {
        for row in 0..30 {
            w.fill(31 - row / 2, 17 + row, 33 + row / 2, 18 + row, color);
        }
    } else {
        (w.context.brush, w.context.pen) = (Some(color), Some(color));
        w.ellipse(16, 16, 48, 48);
    }
    (w.context.text, w.context.transparent) = (0xFFFFFF, true);
    w.text(28, if which == 3 { 28 } else { 24 }, [mark]);
    w.context = context;
}

/// The window of a box, drawn, with its buttons; 0 if the program has no room for another window.
fn open(owner: u32, caption: &str, text: &str, choices: &[(&str, u64)], flags: u32) -> u32 {
    let picture = flags >> 4 & 0xF;
    let left_of_text = if (1..=4).contains(&picture) { 16 + ICON } else { 16 };
    let lines = lines(text);
    let count = choices.len() as i32;
    let widest = lines.iter().map(|l| native::columns(l.chars())).max().unwrap_or(0);
    let row = count * (BUTTON.0 + 10) - 10;
    let width = (widest * 8 + left_of_text - 16).max(row).max(200) + 32;
    let high = (lines.len() as i32 * 18).max(if left_of_text > 16 { 32 } else { 0 });
    let height = 16 + high + 16 + BUTTON.1 + 12;
    let id = native::create(owner, String::from(caption), width, height, 0, Some(BACKGROUND));
    if id == 0 {
        return 0;
    }
    native::with(id, |w| {
        (w.system, w.paint, w.erase) = (true, false, false);
        (w.context.text, w.context.transparent) = (0, true);
        for (n, line) in lines.iter().enumerate() {
            w.text(left_of_text, 16 + n as i32 * 18, line.chars());
        }
        if left_of_text > 16 {
            icon(w, picture);
        }
    });
    let left = (width - row) / 2;
    for (n, &(label, answer)) in choices.iter().enumerate() {
        let rect = (left + n as i32 * (BUTTON.0 + 10), height - BUTTON.1 - 12, BUTTON.0, BUTTON.1);
        let button = native::add_child(id, answer, children::BUTTON, rect, String::from(label));
        // a tab stop each, the first one starts the group of the arrows
        let group = if n == 0 { WS_GROUP } else { 0 };
        children::set_child_style(button, false, WS_TABSTOP | group);
    }
    let default = (flags >> 8 & 0xF) as usize;
    native::with(id, |w| (w.focus, w.cues) = (Some(if default < choices.len() { default } else { 0 }), true));
    id
}

impl Process {
    /// A string of the program, cut off after `limit` units; bytes that are not UTF-8 (or UTF-16) become U+FFFD.
    fn clipped(&mut self, address: u64, limit: u64, wide: bool) -> Option<String> {
        let size = if wide { 2 } else { 1 };
        let mut units = Vec::new();
        for i in 0..limit {
            let mut unit = [0u8; 2];
            for (k, byte) in unit.iter_mut().take(size).enumerate() {
                let at = self.translate(address.checked_add(i * size as u64 + k as u64)?, false)?;
                // SAFETY: a byte of the program's readable memory, translated
                *byte = unsafe { (at as *const u8).read() };
            }
            match u16::from_le_bytes(unit) {
                0 => break,
                u => units.push(u),
            }
        }
        Some(if wide {
            String::from_utf16_lossy(&units)
        } else {
            String::from_utf8_lossy(&units.iter().map(|&u| u as u8).collect::<Vec<_>>()).into_owned()
        })
    }

    /// Opens a box for the caller's loop: its window handle, or `UNASKED` with the answer if there is no one to ask.
    fn box_open(&mut self, [text, caption, flags, wide]: [u64; 4]) -> u64 {
        let wide = wide != 0;
        let text = self.clipped(text, TEXT, wide).unwrap_or_default();
        let caption = self.clipped(caption, CAPTION, wide).unwrap_or_else(|| String::from("Error"));
        match self.show_box(&caption, &text, flags as u32) {
            Ok(id) => WND_BASE + id as u64,
            Err(answer) => UNASKED | answer,
        }
    }

    fn show_box(&mut self, caption: &str, text: &str, flags: u32) -> Result<u32, u64> {
        let choices = buttons(flags);
        let id = if crate::gui::active() { open(self.id as u32, caption, text, choices, flags) } else { 0 };
        if id == 0 {
            console::print_for(self.output_terminal, &alloc::format!("\n[{caption}] {text}\n"));
            return Err(unasked(choices));
        }
        Ok(id)
    }

    /// Shows a box and waits for the answer, for callers in the kernel (16 bit programs). The caller holds the process
    /// lock, which is given up while it waits.
    pub(in crate::process) fn ask_box(&mut self, caption: &str, text: &str, flags: u32) -> u64 {
        let id = match self.show_box(caption, text, flags) {
            Ok(id) => id,
            Err(answer) => return answer,
        };
        self.own.unlock();
        let answer = loop {
            if let Some(answer) = answered(id, flags) {
                break answer;
            }
            task::sleep(2);
            if self.interrupted() {
                break cancelled(flags);
            }
        };
        native::close(id);
        self.own.lock();
        answer
    }
}

/// The answer when the box goes away without a choice: Escape's, else the default button's.
fn cancelled(flags: u32) -> u64 {
    let choices = buttons(flags);
    // MB_DEFBUTTON2 and 3
    let default = choices.get((flags >> 8 & 0xF) as usize).unwrap_or(&choices[0]).1;
    escape(choices).unwrap_or(default)
}

/// What the user chose in the box of window `id`, from the events that wait for it.
fn answered(id: u32, flags: u32) -> Option<u64> {
    let choices = buttons(flags);
    let default = choices.get((flags >> 8 & 0xF) as usize).unwrap_or(&choices[0]).1;
    loop {
        let event = match native::with(id, |w| w.events.pop_front()) {
            // the window is gone (the program destroyed it)
            None => return Some(cancelled(flags)),
            Some(None) => return None,
            Some(Some(event)) => event,
        };
        let chosen = match (event.message, event.wparam) {
            // WM_COMMAND carries the answer as the id of the button
            (native::WM_COMMAND, answer) => Some(answer & 0xFFFF),
            (native::WM_CLOSE, _) | (native::WM_KEYDOWN, VK_ESCAPE) => escape(choices),
            // Enter presses the button with the focus; Tab and the arrows move it
            (native::WM_KEYDOWN, VK_RETURN) if native::peek(id, |w| w.focus) == Some(None) => Some(default),
            (native::WM_KEYDOWN, key) => {
                native_dialog::window_key(id, native::WM_KEYDOWN, key, event.mods & 1 != 0);
                None
            }
            _ => None,
        };
        if chosen.is_some() {
            return chosen;
        }
    }
}

/// Checks of the buttons and the line breaking, for `selftest`.
pub(super) fn selftest() -> bool {
    let long = "word ".repeat(30);
    let broken = lines(&long);
    broken.len() == 3
        && broken.iter().all(|l| l.len() <= COLUMNS)
        && lines(&"x".repeat(130)).len() == 3
        && lines("one\r\ntwo") == ["one", "two"]
        && lines(&"a\n".repeat(100)).len() == LINES
        && unasked(buttons(0)) == 1
        && unasked(buttons(1)) == 2
        && unasked(buttons(4)) == 7
        && escape(buttons(4)).is_none()
        && escape(buttons(3)) == Some(2)
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    match name {
        "DerpBoxOpen" => Done::Return(p.box_open(a)),
        // DerpBoxAnswer(window, flags): 0 while nothing is chosen; the box closes with the answer
        "DerpBoxAnswer" => match window_of(p, a[0]) {
            Some(id) => match answered(id, a[1] as u32) {
                Some(answer) => {
                    native::close(id);
                    Done::Return(answer)
                }
                None => Done::Return(0),
            },
            None => Done::Return(cancelled(a[1] as u32)),
        },
        _ => Done::Next,
    }
}
