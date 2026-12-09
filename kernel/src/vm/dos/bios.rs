//! The BIOS: the interrupt table and stubs, the BIOS data area, and INT 10h (video), 11h, 12h, 13h, 15h, 16h (keyboard),
//! 1Ah (time), 33h (mouse driver: not installed).

use super::{BIOS, Dos, Host};
use crate::vm::Reg;

/// Vectors with a service; every other one points at a plain `iret`.
const SERVED: [u8; 15] = [0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x1A, 0x20, 0x21, 0x27, 0x29, 0x2F, 0x33];
const IRET_AT: u16 = 0x800;
const TICKS: usize = 0x46C;

/// The scan code of a typed character (a US keyboard; letters, digits and the usual keys).
fn scan_code(c: u8) -> u8 {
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

/// (ASCII, scan code) of a typed character; what has no ASCII form becomes '?'.
pub fn key_pair(c: char) -> (u8, u8) {
    let byte = if c.is_ascii() { c as u8 } else { b'?' };
    let byte = if byte == b'\n' { b'\r' } else { byte };
    (byte, scan_code(byte))
}

impl<H: Host> Dos<H> {
    pub(super) fn install_bios(&mut self) {
        let ram = self.machine.memory.ram();
        let base = (BIOS as usize) << 4;
        for vector in 0..256usize {
            ram[base + vector * 4..base + vector * 4 + 4].copy_from_slice(&[0x0F, 0x01, 0xD9, 0xCF]); // vmmcall; iret
        }
        ram[base + IRET_AT as usize] = 0xCF;
        for vector in 0..256usize {
            let offset = if SERVED.contains(&(vector as u8)) { vector as u16 * 4 } else { IRET_AT };
            ram[vector * 4..vector * 4 + 2].copy_from_slice(&offset.to_le_bytes());
            ram[vector * 4 + 2..vector * 4 + 4].copy_from_slice(&BIOS.to_le_bytes());
        }
        let data = |ram: &mut [u8], at: usize, value: &[u8]| ram[at..at + value.len()].copy_from_slice(value);
        data(ram, 0x410, &0x0021u16.to_le_bytes()); // equipment: a floppy drive, 80x25 colour
        data(ram, 0x413, &640u16.to_le_bytes()); // memory in KiB
        data(ram, 0x449, &[3]); // video mode
        data(ram, 0x44A, &80u16.to_le_bytes());
        data(ram, 0x484, &[24]); // rows - 1
        data(ram, 0x485, &16u16.to_le_bytes()); // character height
    }

    /// The BIOS tick counter (18.2 Hz since start) lives in the data area, where programs read it.
    pub(super) fn update_ticks(&mut self) {
        let ticks = (crate::cpu::ticks() * 1821 / 10_000) as u32;
        if let Some(word) = self.guest(0x40, 0x6C, 4) {
            word.copy_from_slice(&ticks.to_le_bytes());
        }
        debug_assert_eq!(TICKS, 0x46C);
    }

    pub(super) fn service(&mut self, vector: u8) {
        match vector {
            0x10 => self.video(),
            0x11 => self.put(Reg::Ax, 0x0021),
            0x12 => self.put(Reg::Ax, 640),
            0x13 | 0x14 | 0x17 => {
                self.set_ah(1); // failed: no disk, no port
                self.carry(true);
            }
            0x15 => self.system(),
            0x16 => self.keyboard(),
            0x1A => self.clock(),
            0x20 | 0x27 => self.exit = Some(0),
            0x21 => self.dos(),
            0x29 => {
                let c = self.al();
                self.host.write(&[c]);
            }
            0x2F => {}                    // multiplex: nobody answers (AL stays as the caller set it)
            0x33 => self.put(Reg::Ax, 0), // no mouse driver
            _ => {}
        }
    }

    fn video(&mut self) {
        match self.ah() {
            0x00 => {
                // set mode: text modes are the console; graphics modes are not there yet
                let mode = self.al() & 0x7F;
                if mode != 3 && mode != 2 && mode != 7 {
                    self.exit = Some(0xFF);
                    self.host.write(b"\r\nthis program wants a graphics mode: not supported yet\r\n");
                }
            }
            0x02 => self.cursor = ((self.reg(Reg::Dx) >> 8) as u8, self.reg(Reg::Dx) as u8),
            0x03 => {
                let (row, column) = self.cursor;
                self.put(Reg::Dx, (row as u16) << 8 | column as u16);
                self.put(Reg::Cx, 0x0607);
            }
            0x09 | 0x0A => {
                let (c, count) = (self.al(), self.reg(Reg::Cx).min(2000));
                for _ in 0..count {
                    self.host.write(&[c]);
                }
            }
            0x0E => {
                let c = self.al();
                self.host.write(&[c]);
            }
            0x0F => {
                self.put(Reg::Ax, 80 << 8 | 3);
                self.put(Reg::Bx, self.reg(Reg::Bx) & 0x00FF);
            }
            0x13 => {
                let (segment, offset, length) =
                    (self.reg(Reg::Es), self.reg(Reg::Bp), self.reg(Reg::Cx).min(4096) as usize);
                if let Some(text) = self.guest(segment, offset, length) {
                    let text = text.to_vec();
                    self.host.write(&text);
                }
            }
            _ => {} // palette, fonts, pages, scrolling: ignored
        }
    }

    fn system(&mut self) {
        match self.ah() {
            0x88 => self.put(Reg::Ax, 0), // no extended memory
            0x86 => {}                    // wait: done at once
            _ => {
                self.set_ah(0x86); // not supported
                self.carry(true);
            }
        }
    }

    fn keyboard(&mut self) {
        match self.ah() {
            0x00 | 0x10 => {
                let key = self.key.take().or_else(|| self.host.key(true));
                match key {
                    Some((ascii, scan)) => self.put(Reg::Ax, (scan as u16) << 8 | ascii as u16),
                    None => self.exit = Some(0xFF), // the user stopped the program while it waited
                }
            }
            0x01 | 0x11 => {
                if self.key.is_none() {
                    self.key = self.host.key(false);
                }
                match self.key {
                    Some((ascii, scan)) => {
                        self.put(Reg::Ax, (scan as u16) << 8 | ascii as u16);
                        self.zero(false);
                    }
                    None => self.zero(true),
                }
            }
            0x02 | 0x12 => self.set_al(0), // no shift keys held
            _ => {}
        }
    }

    fn clock(&mut self) {
        match self.ah() {
            0x00 => {
                let ticks = (crate::cpu::ticks() * 1821 / 10_000) as u32;
                self.put(Reg::Cx, (ticks >> 16) as u16);
                self.put(Reg::Dx, ticks as u16);
                self.set_al(0);
            }
            _ => self.carry(true), // the real time clock is asked through DOS (INT 21h)
        }
    }
}
