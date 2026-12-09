//! INT 21h: the DOS functions programs use most (console, files for reading, memory, vectors, time, exit).
//! A function that is not here fails with "invalid function" (carry set, AX = 1): the program decides what to do.

use super::{Dos, File, Host, MAX_FILE, TOP};
use crate::vm::Reg;
use alloc::string::String;
use alloc::vec::Vec;

const INVALID_FUNCTION: u16 = 1;
const FILE_NOT_FOUND: u16 = 2;
const ACCESS_DENIED: u16 = 5;
const BAD_HANDLE: u16 = 6;
const NO_MEMORY: u16 = 8;
const BAD_BLOCK: u16 = 9;

impl<H: Host> Dos<H> {
    fn fail(&mut self, code: u16) {
        self.put(Reg::Ax, code);
        self.carry(true);
    }

    fn done(&mut self) {
        self.carry(false);
    }

    /// An ASCIIZ file name at `ds:dx` (at most 127 bytes), in the form the host's file system takes.
    fn path(&mut self) -> Option<String> {
        let (segment, offset) = (self.reg(Reg::Ds), self.reg(Reg::Dx));
        let raw = self.guest(segment, offset, 1)?.first().copied()?;
        let _ = raw;
        let mut text = Vec::new();
        for i in 0..128u16 {
            let byte = *self.guest(segment, offset.wrapping_add(i), 1)?.first()?;
            if byte == 0 {
                let name = String::from_utf8_lossy(&text).replace('\\', "/");
                let name = name
                    .strip_prefix(|c: char| c.is_ascii_alphabetic())
                    .and_then(|r| r.strip_prefix(':'))
                    .unwrap_or(&name);
                return Some(String::from(name));
            }
            text.push(byte);
        }
        None
    }

    fn handle(&self) -> usize {
        self.reg(Reg::Bx) as usize
    }

    pub(super) fn dos(&mut self) {
        let function = self.ah();
        match function {
            0x00 => self.exit = Some(0),
            0x01 | 0x07 | 0x08 => match self.read_key(true) {
                Some((c, _)) => {
                    self.set_al(c);
                    if function == 1 {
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
                } else if let Some((c, _)) = self.read_key(false) {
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
                    match self.guest(segment, offset.wrapping_add(i), 1).and_then(|b| b.first().copied()) {
                        Some(b'$') | None => break,
                        Some(byte) => text.push(byte),
                    }
                }
                self.out(&text);
            }
            0x0A => self.buffered_input(),
            0x0B => {
                let ready = self.peek_key().is_some();
                self.set_al(if ready { 0xFF } else { 0 });
            }
            0x0C => {} // flush the keyboard buffer and call: the nested function is not served
            0x0E => self.put(Reg::Ax, 0x0300 | 3), // select drive: 3 logical drives
            0x19 => self.set_al(2), // the current drive is C:
            0x1A => self.dta = (self.reg(Reg::Ds), self.reg(Reg::Dx)),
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
            0x3B => self.done(), // change directory: there is only the root of the program's volume
            0x3C | 0x3D => self.open(function == 0x3C),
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
                if let Some(slot) = self.guest(segment, offset, 1) {
                    slot[0] = 0; // the current directory is the root
                }
                self.done();
            }
            0x48 => self.allocate(),
            0x49 => self.release(),
            0x4A => self.resize(),
            0x4C => self.exit = Some(self.al()),
            0x4D => self.put(Reg::Ax, 0),
            0x62 | 0x51 => self.put(Reg::Bx, self.psp),
            _ => self.fail(INVALID_FUNCTION),
        }
    }

    fn buffered_input(&mut self) {
        let (segment, offset) = (self.reg(Reg::Ds), self.reg(Reg::Dx));
        let Some(&capacity) = self.guest(segment, offset, 1).and_then(|b| b.first()) else { return };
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
        if let Some(buffer) = self.guest(segment, offset, 3 + line.len()) {
            buffer[1] = line.len() as u8;
            buffer[2..2 + line.len()].copy_from_slice(&line);
            buffer[2 + line.len()] = b'\r';
        }
    }

    fn open(&mut self, create: bool) {
        let Some(path) = self.path() else { return self.fail(FILE_NOT_FOUND) };
        if create {
            return self.fail(ACCESS_DENIED); // files are read only so far
        }
        let Some(data) = self.host.read_file(&path).filter(|d| d.len() <= MAX_FILE) else {
            return self.fail(FILE_NOT_FOUND);
        };
        match (3..self.files.len()).find(|&i| self.files[i].is_none()) {
            Some(handle) => {
                self.files[handle] = Some(File { data, position: 0 });
                self.put(Reg::Ax, handle as u16);
                self.done();
            }
            None => self.fail(4), // too many open files
        }
    }

    fn close(&mut self) {
        let handle = self.handle();
        if handle < 3 {
            return self.done();
        }
        match self.files.get_mut(handle) {
            Some(slot) if slot.is_some() => {
                *slot = None;
                self.done();
            }
            _ => self.fail(BAD_HANDLE),
        }
    }

    fn read(&mut self) {
        let (handle, count) = (self.handle(), self.reg(Reg::Cx) as usize);
        let (segment, offset) = (self.reg(Reg::Ds), self.reg(Reg::Dx));
        if handle == 0 {
            // the keyboard: one line is returned like DOS does for a read of the console
            let mut got = 0;
            while got < count {
                let Some((c, _)) = self.read_key(true) else {
                    self.exit = Some(0xFF);
                    return;
                };
                let echo: &[u8] = if c == b'\r' { b"\r\n" } else { &[c] };
                self.out(echo);
                if let Some(slot) = self.guest(segment, offset.wrapping_add(got as u16), 1) {
                    slot[0] = c;
                }
                got += 1;
                if c == b'\r' {
                    break;
                }
            }
            self.put(Reg::Ax, got as u16);
            return self.done();
        }
        let Some(Some(file)) = self.files.get_mut(handle) else { return self.fail(BAD_HANDLE) };
        let n = count.min(file.data.len() - file.position.min(file.data.len()));
        let chunk = file.data[file.position..file.position + n].to_vec();
        match self.guest(segment, offset, n) {
            Some(target) => {
                target.copy_from_slice(&chunk);
                if let Some(Some(file)) = self.files.get_mut(handle) {
                    file.position += n;
                }
                self.put(Reg::Ax, n as u16);
                self.done();
            }
            None => self.fail(ACCESS_DENIED),
        }
    }

    fn write(&mut self) {
        let (handle, count) = (self.handle(), self.reg(Reg::Cx) as usize);
        if handle != 1 && handle != 2 {
            return self.fail(if self.files.get(handle).is_some_and(Option::is_some) {
                ACCESS_DENIED
            } else {
                BAD_HANDLE
            });
        }
        let (segment, offset) = (self.reg(Reg::Ds), self.reg(Reg::Dx));
        match self.guest(segment, offset, count) {
            Some(text) => {
                let text = text.to_vec();
                self.out(&text);
                self.put(Reg::Ax, count as u16);
                self.done();
            }
            None => self.fail(ACCESS_DENIED),
        }
    }

    fn seek(&mut self) {
        let handle = self.handle();
        let delta = ((self.reg(Reg::Cx) as u32) << 16 | self.reg(Reg::Dx) as u32) as i32 as i64;
        let method = self.al();
        let Some(Some(file)) = self.files.get_mut(handle) else { return self.fail(BAD_HANDLE) };
        let base = match method {
            0 => 0,
            1 => file.position as i64,
            2 => file.data.len() as i64,
            _ => return self.fail(INVALID_FUNCTION),
        };
        let position = (base + delta).clamp(0, file.data.len() as i64 + 0x10000) as usize;
        file.position = position;
        self.put(Reg::Dx, (position >> 16) as u16);
        self.put(Reg::Ax, position as u16);
        self.done();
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
    fn gaps(&self) -> Vec<(u16, u16)> {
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
fn date() -> (u16, u8, u8, u8) {
    let Some((c, _)) = crate::clock::local::local_time() else { return (1980, 1, 1, 2) };
    let (y, m, d) = (c.year, c.month as i64, c.day as i64);
    // Zeller-like day of week (Sakamoto)
    const T: [i64; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let year = if m < 3 { y - 1 } else { y };
    let weekday = (year + year / 4 - year / 100 + year / 400 + T[(m - 1).clamp(0, 11) as usize] + d) % 7;
    (y as u16, m as u8, d as u8, weekday as u8)
}

fn time() -> (u8, u8, u8) {
    match crate::clock::local::local_time() {
        Some((c, _)) => (c.hour as u8, c.minute as u8, c.second as u8),
        None => (0, 0, 0),
    }
}
