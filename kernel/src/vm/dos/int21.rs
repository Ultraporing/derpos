//! INT 21h: the DOS functions programs use most (console, files for reading, memory, vectors, time, exit).
//! A function that is not here fails with "invalid function" (carry set, AX = 1): the program decides what to do.

use super::{Dos, Host, TOP};
use crate::vm::Reg;
use alloc::string::String;
use alloc::vec::Vec;

pub(super) const INVALID_FUNCTION: u16 = 1;
pub(super) const FILE_NOT_FOUND: u16 = 2;
pub(super) const ACCESS_DENIED: u16 = 5;
pub(super) const BAD_HANDLE: u16 = 6;
pub(super) const NO_MEMORY: u16 = 8;
const BAD_BLOCK: u16 = 9;

impl<H: Host> Dos<H> {
    pub(super) fn fail(&mut self, code: u16) {
        self.put(Reg::Ax, code);
        self.carry(true);
    }

    pub(super) fn done(&mut self) {
        self.carry(false);
    }

    /// An ASCIIZ file name at `ds:dx` (at most 127 bytes), in the form the host's file system takes.
    pub(super) fn path(&mut self) -> Option<String> {
        let (segment, offset) = (self.reg(Reg::Ds), self.reg(Reg::Dx));
        self.path_at(segment, offset)
    }

    pub(super) fn path_at(&mut self, segment: u16, offset: u16) -> Option<String> {
        self.client(segment, offset, 1)?;
        let mut text = Vec::new();
        for i in 0..128u16 {
            let byte = *self.client(segment, offset.wrapping_add(i), 1)?.first()?;
            if byte == 0 {
                let name = String::from_utf8_lossy(&text).replace('\\', "/");
                // the drive: A: and B: are the floppy, any other letter is the program's own volume
                let floppy =
                    name.len() >= 2 && matches!(name.as_bytes()[0] | 0x20, b'a' | b'b') && name.as_bytes()[1] == b':';
                let rest = name
                    .strip_prefix(|c: char| c.is_ascii_alphabetic())
                    .and_then(|r| r.strip_prefix(':'))
                    .unwrap_or(&name);
                if floppy {
                    return Some(alloc::format!("A:{rest}"));
                }
                if name.len() >= 2 && name.as_bytes()[0] | 0x20 == b'd' && name.as_bytes()[1] == b':' {
                    return Some(alloc::format!("D:{rest}"));
                }
                return Some(self.in_current_directory(rest));
            }
            text.push(byte);
        }
        None
    }

    pub(super) fn handle(&self) -> usize {
        self.reg(Reg::Bx) as usize
    }

    pub(super) fn dos(&mut self) {
        let function = self.ah();
        match function {
            0x00 => self.end_program(0),
            0x01 | 0x07 | 0x08 => match self.read_char(true) {
                Some(c) => {
                    self.set_al(c);
                    if function == 1 && c != 0 {
                        self.out(&[c]);
                    }
                }
                None => self.exit = Some(0xFF),
            },
            0x02 => {
                let c = self.reg(Reg::Dx) as u8;
                self.out(&[c]);
            }
            0x06 => {
                let c = self.reg(Reg::Dx) as u8;
                if c != 0xFF {
                    self.out(&[c]);
                } else if let Some(c) = self.read_char(false) {
                    self.set_al(c);
                    self.zero(false);
                } else {
                    self.set_al(0);
                    self.zero(true);
                }
            }
            0x09 => {
                let (segment, offset) = (self.reg(Reg::Ds), self.reg(Reg::Dx));
                let mut text = Vec::new();
                for i in 0..0x8000u16 {
                    match self.client(segment, offset.wrapping_add(i), 1).and_then(|b| b.first().copied()) {
                        Some(b'$') | None => break,
                        Some(byte) => text.push(byte),
                    }
                }
                self.out(&text);
            }
            0x0A => self.buffered_input(),
            0x0B => {
                let ready = self.char_ready();
                self.set_al(if ready { 0xFF } else { 0 });
            }
            0x0C => self.flush_and_call(),
            0x0E => self.put(Reg::Ax, 0x0300 | 3), // select drive: 3 logical drives
            0x19 => self.set_al(2),                // the current drive is C:
            0x1A => self.dta = (self.reg(Reg::Ds), self.reg(Reg::Dx)),
            // the vectors of a protected mode program are its own ones, not the real mode table
            0x25 if self.in_protected() => {
                let (vector, segment, offset) = (self.al(), self.reg(Reg::Ds), self.machine.edx());
                if !self.set_pm_vector(vector, segment, offset) {
                    self.fail(ACCESS_DENIED);
                }
            }
            0x35 if self.in_protected() => {
                let (segment, offset) = self.pm_vector(self.al());
                self.machine.set_ebx(offset);
                self.load_selector(0, segment);
            }
            0x25 => {
                let (vector, segment, offset) = (self.al() as usize, self.reg(Reg::Ds), self.reg(Reg::Dx));
                if let Some(slot) = self.guest(0, vector as u16 * 4, 4) {
                    slot[..2].copy_from_slice(&offset.to_le_bytes());
                    slot[2..].copy_from_slice(&segment.to_le_bytes());
                }
            }
            0x2A => {
                let (year, month, day, weekday) = date();
                self.put(Reg::Cx, year);
                self.put(Reg::Dx, (month as u16) << 8 | day as u16);
                self.set_al(weekday);
            }
            0x2C => {
                let (hour, minute, second) = time();
                self.put(Reg::Cx, (hour as u16) << 8 | minute as u16);
                self.put(Reg::Dx, (second as u16) << 8);
            }
            0x2F => {
                let (segment, offset) = self.dta;
                self.put(Reg::Es, segment);
                self.put(Reg::Bx, offset);
            }
            0x30 => {
                self.put(Reg::Ax, 5); // DOS 5.0
                self.put(Reg::Bx, 0xFF00);
            }
            0x33 => {
                if self.al() == 0 {
                    self.put(Reg::Dx, self.reg(Reg::Dx) & 0xFF00); // break checking off
                }
            }
            0x35 => {
                let vector = self.al() as u16 * 4;
                if let Some(slot) = self.guest(0, vector, 4) {
                    let (offset, segment) =
                        (u16::from_le_bytes([slot[0], slot[1]]), u16::from_le_bytes([slot[2], slot[3]]));
                    self.put(Reg::Bx, offset);
                    self.put(Reg::Es, segment);
                }
            }
            0x3B => self.change_directory(),
            0x3C | 0x3D => self.open(function == 0x3C),
            0x41 => self.delete(),
            0x4E | 0x4F => self.find(function == 0x4E),
            0x3E => self.close(),
            0x3F => self.read(),
            0x40 => self.write(),
            0x42 => self.seek(),
            0x44 => self.ioctl(),
            0x43 => {
                // file attributes: a file that can be read exists as an ordinary archive file
                let Some(path) = self.path() else { return self.fail(FILE_NOT_FOUND) };
                if self.al() != 0 {
                    return self.fail(ACCESS_DENIED);
                }
                if self.host.read_file(&path).is_some() {
                    self.put(Reg::Cx, 0x20);
                    self.done();
                } else {
                    self.fail(FILE_NOT_FOUND);
                }
            }
            0x47 => {
                let (segment, offset) = (self.reg(Reg::Ds), self.reg(Reg::Si));
                let cwd = self.cwd.replace('/', "\\");
                if let Some(slot) = self.client(segment, offset, cwd.len() + 1) {
                    slot[..cwd.len()].copy_from_slice(cwd.as_bytes());
                    slot[cwd.len()] = 0;
                }
                self.done();
            }
            0x48 => self.allocate(),
            0x49 => self.release(),
            0x4A => self.resize(),
            0x4B => self.exec(),
            0x4C => self.end_program(self.al()),
            0x4D => self.put(Reg::Ax, self.child_code),
            0x62 | 0x51 => self.put(Reg::Bx, self.psp),
            // long file names (Windows 95): not offered; AX=7100h with carry is how programs such as DJGPP's library
            // tell that the function does not exist and fall back to short names
            0x71 => {
                self.put(Reg::Ax, 0x7100);
                self.carry(true);
            }
            _ => {
                if !self.dos_extra(function) {
                    self.fail(INVALID_FUNCTION)
                }
            }
        }
    }

    /// 0Ch: empty the keyboard buffer, then do the input function AL names.
    fn flush_and_call(&mut self) {
        self.flush_keys();
        let next = self.al();
        if matches!(next, 0x01 | 0x06 | 0x07 | 0x08 | 0x0A) {
            self.set_ah(next);
            self.dos();
        } else {
            self.set_al(0);
        }
    }

    fn buffered_input(&mut self) {
        let (segment, offset) = (self.reg(Reg::Ds), self.reg(Reg::Dx));
        let Some(&capacity) = self.client(segment, offset, 1).and_then(|b| b.first()) else { return };
        let mut line = Vec::new();
        loop {
            let Some((c, _)) = self.read_key(true) else {
                self.exit = Some(0xFF);
                return;
            };
            match c {
                b'\r' => {
                    self.out(b"\r\n");
                    break;
                }
                8 if !line.is_empty() => {
                    line.pop();
                    self.out(b"\x08 \x08");
                }
                32..=126 if line.len() + 1 < capacity.max(1) as usize => {
                    line.push(c);
                    self.out(&[c]);
                }
                _ => {}
            }
        }
        if let Some(buffer) = self.client(segment, offset, 3 + line.len()) {
            buffer[1] = line.len() as u8;
            buffer[2..2 + line.len()].copy_from_slice(&line);
            buffer[2 + line.len()] = b'\r';
        }
    }

    fn ioctl(&mut self) {
        match self.al() {
            0 => {
                // device information: the standard handles are the console, others files
                let handle = self.handle();
                if handle < 3 {
                    self.put(Reg::Dx, 0x80D3);
                    self.done();
                } else if self.files.get(handle).is_some_and(Option::is_some) {
                    self.put(Reg::Dx, 0);
                    self.done();
                } else {
                    self.fail(BAD_HANDLE);
                }
            }
            _ => self.fail(INVALID_FUNCTION),
        }
    }

    /// The free gaps between the blocks given out, in paragraphs: (start, length).
    pub(super) fn gaps(&self) -> Vec<(u16, u16)> {
        let mut blocks = self.blocks.clone();
        blocks.sort();
        let mut out = Vec::new();
        let mut at = super::FIRST;
        for (start, length) in blocks {
            if start > at {
                out.push((at, start - at));
            }
            at = at.max(start.saturating_add(length));
        }
        if TOP > at {
            out.push((at, TOP - at));
        }
        out
    }

    fn allocate(&mut self) {
        let wanted = self.reg(Reg::Bx);
        let gaps = self.gaps();
        match gaps.iter().find(|g| g.1 >= wanted) {
            Some(&(start, _)) if wanted > 0 => {
                self.blocks.push((start, wanted));
                self.put(Reg::Ax, start);
                self.done();
            }
            _ => {
                let largest = gaps.iter().map(|g| g.1).max().unwrap_or(0);
                self.put(Reg::Bx, largest);
                self.fail(NO_MEMORY);
            }
        }
    }

    fn release(&mut self) {
        let segment = self.reg(Reg::Es);
        match self.blocks.iter().position(|b| b.0 == segment) {
            Some(at) => {
                self.blocks.remove(at);
                self.done();
            }
            None => self.fail(BAD_BLOCK),
        }
    }

    fn resize(&mut self) {
        let (segment, wanted) = (self.reg(Reg::Es), self.reg(Reg::Bx));
        let Some(at) = self.blocks.iter().position(|b| b.0 == segment) else { return self.fail(BAD_BLOCK) };
        let old = self.blocks[at];
        self.blocks.remove(at);
        let room =
            self.gaps().iter().find(|g| g.0 <= segment && segment < g.0 + g.1.max(1)).map(|g| g.0 + g.1 - segment);
        let possible = room.unwrap_or(0).max(0);
        if wanted <= possible {
            self.blocks.push((segment, wanted));
            self.done();
        } else {
            self.blocks.push(old);
            self.put(Reg::Bx, possible);
            self.fail(NO_MEMORY);
        }
    }
}

/// (year, month, day, weekday with 0 = Sunday) of the local date.
pub(super) fn date() -> (u16, u8, u8, u8) {
    let Some((c, _)) = crate::clock::local::local_time() else { return (1980, 1, 1, 2) };
    let (y, m, d) = (c.year, c.month as i64, c.day as i64);
    // Zeller-like day of week (Sakamoto)
    const T: [i64; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let year = if m < 3 { y - 1 } else { y };
    let weekday = (year + year / 4 - year / 100 + year / 400 + T[(m - 1).clamp(0, 11) as usize] + d) % 7;
    (y as u16, m as u8, d as u8, weekday as u8)
}

pub(super) fn time() -> (u8, u8, u8) {
    match crate::clock::local::local_time() {
        Some((c, _)) => (c.hour as u8, c.minute as u8, c.second as u8),
        None => (0, 0, 0),
    }
}
