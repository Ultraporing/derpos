//! `dos <program.com|.exe> [arguments]`: runs a DOS program in a real mode guest (docs: vm/dos).

use super::dosgfx::Gfx;
use crate::files::Files;
use crate::input::{KeyEvent, Mods, Source};
use crate::vm::dos::{self, GuestKey, Host};
use crate::{console, input, println, script, task};
use alloc::string::String;
use alloc::vec::Vec;

struct Shell<'a> {
    files: &'a mut Files,
    stopped: bool,
    gfx: Gfx,
    title: String,
}

impl Host for Shell<'_> {
    fn write(&mut self, bytes: &[u8]) {
        // DOS text: CR LF, backspace and tab act on the console; other control characters and the upper half
        // of the character set are shown as '?'
        let mut text = String::new();
        for &b in bytes {
            match b {
                b'\n' => text.push('\n'),
                b'\t' => text.push_str("    "),
                8 => {
                    console::print_str(&core::mem::take(&mut text));
                    console::erase(1);
                }
                32..=126 => text.push(b as char),
                b'\r' | 7 | 0 => {}
                _ => text.push('?'),
            }
        }
        console::print_str(&text);
    }

    fn poll_key(&mut self) -> Option<GuestKey> {
        if self.gfx.has_window() {
            return self.gfx.poll();
        }
        loop {
            let event = input::script::next()
                .map(|c| input::Event::Key(typed_key(c)))
                .or_else(|| input::next_event(input::Target::CONSOLE))?;
            let input::Event::Key(key) = event else { continue };
            if key.typed() == Some('\x03') {
                self.stopped = true; // Ctrl+C
                return None;
            }
            if let Some(guest) = guest_key(&key) {
                return Some(guest);
            }
        }
    }

    fn idle(&mut self) {
        task::wait(crate::process::background_key(), 1);
    }

    fn read_file(&mut self, path: &str) -> Option<Vec<u8>> {
        self.files.read(path).ok()
    }

    fn graphics(&mut self, on: bool) -> Result<(), &'static str> {
        if on {
            self.gfx.start(&self.title)
        } else {
            self.gfx.end();
            Ok(())
        }
    }

    fn show(&mut self, rgb: &[u32]) {
        self.gfx.show(rgb);
    }

    fn stop(&mut self) -> bool {
        if self.gfx.stopped {
            return true;
        }
        // the keys are read now and then so that Ctrl+C is seen by a program that never asks for one
        if let Some('\x03') = input::next_char(input::Target::CONSOLE) {
            self.stopped = true;
        }
        self.stopped || script::interrupted()
    }
}

pub fn dos(args: &str, files: &mut Files) {
    let words = crate::pipe::words(args);
    let Some(program) = words.first() else {
        println!("usage: dos <program.com|program.exe> [arguments]");
        script::fail();
        return;
    };
    if let Err(e) = crate::vm::available() {
        println!("dos: {e}");
        script::fail();
        return;
    }
    let data = match files.read(program) {
        Ok(data) => data,
        Err(e) => {
            println!("dos: {program}: {e}");
            script::fail();
            return;
        }
    };
    let rest: String = words[1..].join(" ");
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    match dos::run(
        Shell { files, stopped: false, gfx: Gfx::default(), title: alloc::format!("DOS: {name}") },
        &data,
        name,
        &rest,
    ) {
        Ok(0) => println!(""),
        Ok(code) => {
            println!("\ndos: exit code {code}");
            script::set_status(code as i32);
        }
        Err(e) => {
            println!("\ndos: {e}");
            script::fail();
        }
    }
}

/// A character from a script as a key press.
fn typed_key(c: char) -> KeyEvent {
    KeyEvent { source: Source::Serial, code: 0, key: c, pressed: true, repeat: false, mods: Mods::NONE }
}

/// The scan code (set 1) and whether it is an 0xE0 key, for the keys that matter to DOS programs.
fn scan_of(key: &KeyEvent) -> Option<(u8, bool)> {
    use crate::text::*;
    let by_char = match key.key {
        UP => Some((0x48, true)),
        DOWN => Some((0x50, true)),
        LEFT => Some((0x4B, true)),
        RIGHT => Some((0x4D, true)),
        HOME => Some((0x47, true)),
        END => Some((0x4F, true)),
        PAGE_UP => Some((0x49, true)),
        PAGE_DOWN => Some((0x51, true)),
        INSERT => Some((0x52, true)),
        DELETE => Some((0x53, true)),
        _ => None,
    };
    if by_char.is_some() {
        return by_char;
    }
    match key.source {
        Source::Ps2 => Some((key.code as u8, key.code > 0xFF)),
        Source::Usb => match key.code {
            0xE0 | 0xE4 => Some((0x1D, key.code == 0xE4)),
            0xE1 => Some((0x2A, false)),
            0xE5 => Some((0x36, false)),
            0xE2 | 0xE6 => Some((0x38, key.code == 0xE6)),
            0x3A..=0x43 => Some((0x3B + (key.code - 0x3A) as u8, false)), // F1 to F10
            0x44 => Some((0x57, false)),
            0x45 => Some((0x58, false)),
            code => crate::keymap::usage_to_scancode(code as u8).map(|s| (s, false)),
        },
        Source::Serial => match key.key {
            c if c.is_ascii() && c != '\0' => Some((scan_for_ascii(c as u8), false)),
            _ => None,
        },
    }
}

pub(super) fn scan_for_ascii(c: u8) -> u8 {
    const ROWS: [(&[u8], u8); 3] = [(b"qwertyuiop", 0x10), (b"asdfghjkl", 0x1E), (b"zxcvbnm", 0x2C)];
    let lower = c.to_ascii_lowercase();
    for (row, first) in ROWS {
        if let Some(at) = row.iter().position(|&k| k == lower) {
            return first + at as u8;
        }
    }
    match c {
        b'1'..=b'9' => 2 + (c - b'1'),
        b'0' => 11,
        b'\r' | b'\n' => 0x1C,
        27 => 1,
        b' ' => 0x39,
        8 => 0x0E,
        b'\t' => 0x0F,
        _ => 0,
    }
}

fn guest_key(key: &KeyEvent) -> Option<GuestKey> {
    let (scan, extended) = scan_of(key)?;
    let ascii = match key.key {
        '\n' => b'\r',
        c if c.is_ascii() && c != '\0' => c as u8,
        _ => 0,
    };
    Some(GuestKey { ascii, scan, extended, pressed: key.pressed })
}
