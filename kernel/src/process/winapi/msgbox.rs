//! `MessageBox`: on the desktop a window of the program with a button for each answer, drawn by the kernel; the
//! calling thread waits until one is chosen. Without the desktop the text goes to the terminal and the call takes the
//! answer that changes nothing (No or Cancel where there is one).

use super::*;
use crate::gui::native;

const TEXT: u64 = 1024;
const CAPTION: u64 = 128;
const COLUMNS: usize = 60;
const LINES: usize = 16;
const BUTTON: (i32, i32) = (80, 26);
const BACKGROUND: u32 = 0xF0F0F0;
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

/// The window of a box, drawn, with its buttons; 0 if the program has no room for another window.
fn open(owner: u32, caption: &str, text: &str, choices: &[(&str, u64)]) -> u32 {
    let lines = lines(text);
    let count = choices.len() as i32;
    let widest = lines.iter().map(|l| native::columns(l.chars())).max().unwrap_or(0);
    let row = count * (BUTTON.0 + 10) - 10;
    let width = (widest * 8).max(row).max(200) + 32;
    let height = 16 + lines.len() as i32 * 18 + 16 + BUTTON.1 + 12;
    let id = native::create(owner, String::from(caption), width, height, 0, Some(BACKGROUND));
    if id == 0 {
        return 0;
    }
    native::with(id, |w| {
        (w.system, w.paint, w.erase) = (true, false, false);
        (w.context.text, w.context.transparent) = (0, true);
        for (n, line) in lines.iter().enumerate() {
            w.text(16, 16 + n as i32 * 18, line.chars());
        }
    });
    let left = (width - row) / 2;
    for (n, &(label, answer)) in choices.iter().enumerate() {
        let rect = (left + n as i32 * (BUTTON.0 + 10), height - BUTTON.1 - 12, BUTTON.0, BUTTON.1);
        native::add_child(id, answer, 1, rect, String::from(label));
    }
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

    /// `MessageBox(owner, text, caption, type)`; runs without the process lock while it waits.
    fn message_box(&mut self, [_, text, caption, flags]: [u64; 4], wide: bool) -> u64 {
        self.own.lock();
        let text = self.clipped(text, TEXT, wide).unwrap_or_default();
        let caption = self.clipped(caption, CAPTION, wide).unwrap_or_else(|| String::from("Error"));
        let answer = self.ask_box(&caption, &text, flags as u32);
        self.own.unlock();
        answer
    }

    /// Shows a box and waits for the answer. The caller holds the process lock, which is given up while it waits.
    pub(in crate::process) fn ask_box(&mut self, caption: &str, text: &str, flags: u32) -> u64 {
        let choices = buttons(flags);
        let id = if crate::gui::active() { open(self.id as u32, caption, text, choices) } else { 0 };
        if id == 0 {
            console::print_for(self.output_terminal, &alloc::format!("\n[{caption}] {text}\n"));
            return unasked(choices);
        }
        self.own.unlock();
        // MB_DEFBUTTON2 and 3
        let default = choices.get((flags >> 8 & 0xF) as usize).unwrap_or(&choices[0]).1;
        let answer = loop {
            let event = native::with(id, |w| w.events.pop_front());
            let chosen = match event {
                // the window is gone (the program destroyed it)
                None => break escape(choices).unwrap_or(default),
                Some(Some(e)) => match (e.message, e.wparam) {
                    (native::WM_COMMAND, answer) => Some(answer),
                    (native::WM_CLOSE, _) | (native::WM_KEYDOWN, VK_ESCAPE) => escape(choices),
                    (native::WM_KEYDOWN, VK_RETURN) => Some(default),
                    _ => None,
                },
                Some(None) => {
                    task::sleep(2);
                    None
                }
            };
            if let Some(answer) = chosen {
                break answer;
            }
            if self.interrupted() {
                break escape(choices).unwrap_or(default);
            }
        };
        native::close(id);
        self.own.lock();
        answer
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
        // the Ex forms take a language as a fifth argument
        "MessageBoxA" | "MessageBoxW" | "MessageBoxExA" | "MessageBoxExW" => {
            Done::Return(p.message_box(a, name.ends_with('W')))
        }
        _ => Done::Next,
    }
}
