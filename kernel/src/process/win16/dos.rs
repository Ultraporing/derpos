//! `INT 21h` of a 16 bit program: the DOS calls the start-up code and C libraries of the time use. The files are the
//! program's own descriptors (DOS handle 5 is descriptor 3), so the rules of Windows programs about where they may
//! write hold here too.

use super::api::{Call, Far as At, Function, function};
use super::*;
use alloc::string::String;

/// KERNEL's file functions: the DOS calls behind a function call.
pub(super) const API: &[Function] = &[
    function("KERNEL", 81, "_LCLOSE", 2, l_close),
    function("KERNEL", 82, "_LREAD", 8, l_read),
    function("KERNEL", 83, "_LCREAT", 6, l_create),
    function("KERNEL", 84, "_LLSEEK", 8, l_seek),
    function("KERNEL", 85, "_LOPEN", 6, l_open),
    function("KERNEL", 86, "_LWRITE", 8, l_write),
];

/// Handles 5 and up are files: descriptor = handle - 2.
const FIRST_FILE: u16 = 5;
const PATH_LIMIT: usize = 260;

/// The registers of a DOS call.
pub(super) struct Registers {
    pub ax: u16,
    pub bx: u16,
    pub cx: u16,
    pub dx: u16,
    pub ds: u16,
    pub es: u16,
    pub carry: bool,
}

/// DOS error codes: function number invalid, file not found, access denied, invalid handle.
const INVALID_FUNCTION: u16 = 1;
const NOT_FOUND: u16 = 2;
const ACCESS_DENIED: u16 = 5;
const INVALID_HANDLE: u16 = 6;

fn dos_error(error: i64) -> u16 {
    match error {
        -2 => NOT_FOUND,
        -9 => INVALID_HANDLE,
        _ => ACCESS_DENIED,
    }
}

impl Process {
    /// Serves one DOS call; None if the program has ended itself (with the code in AL).
    pub(super) fn dos(&mut self, r: &mut Registers) -> Option<()> {
        let (function, al) = ((r.ax >> 8) as u8, r.ax as u8);
        r.carry = false;
        let result: Result<(), u16> = match function {
            0x00 | 0x4C => return None,
            0x02 => {
                self.dos_print(&[r.dx as u8]);
                Ok(())
            }
            0x09 => {
                let text = self.win16_string_to(Far { segment: r.ds, offset: r.dx }, b'$', 4096);
                text.map(|t| self.dos_print(&t)).ok_or(ACCESS_DENIED)
            }
            0x0E => {
                r.ax = r.ax & 0xFF00 | 26;
                Ok(())
            }
            0x19 => {
                r.ax = r.ax & 0xFF00 | 2; // C:
                Ok(())
            }
            // interrupt vectors: nothing here raises the interrupts a program would hook
            0x25 | 0x1A => Ok(()),
            0x35 => {
                (r.es, r.bx) = (0, 0);
                Ok(())
            }
            0x2A | 0x2C => {
                dos_clock(r, function);
                Ok(())
            }
            0x30 => {
                (r.ax, r.bx, r.cx) = (0x0005, 0, 0);
                Ok(())
            }
            0x33 => {
                r.dx &= 0xFF00;
                Ok(())
            }
            0x3C | 0x3D => self.dos_open(r, function == 0x3C),
            0x3E => self.dos_close(r.bx),
            0x3F | 0x40 => self.dos_transfer(r, function == 0x40),
            0x41 => self.dos_delete(r),
            0x42 => self.dos_seek(r, al),
            0x44 if al == 0 => {
                // the standard handles are the console device, everything else a file
                r.dx = if r.bx < 3 { 0x80D3 } else { 2 };
                r.ax = r.dx;
                Ok(())
            }
            0x62 => {
                r.bx = self.win16.as_ref().map_or(0, |w| w.psp);
                Ok(())
            }
            _ => Err(INVALID_FUNCTION),
        };
        if let Err(code) = result {
            (r.ax, r.carry) = (code, true);
        }
        Some(())
    }

    fn dos_print(&mut self, text: &[u8]) {
        let line: Vec<u8> = text.iter().copied().filter(|&b| b >= 32 || b == b'\n' || b == b'\t').collect();
        let console = self.stdio[1].is_none();
        self.write_data(1, line, console);
    }

    /// The path at DS:DX as DerpOS knows it.
    fn dos_name(&mut self, r: &Registers) -> Result<String, u16> {
        let name = self.win16_string(Far { segment: r.ds, offset: r.dx }, PATH_LIMIT).ok_or(ACCESS_DENIED)?;
        let name: String = name.iter().map(|&b| b as char).collect();
        if name.is_empty() {
            return Err(NOT_FOUND);
        }
        let path = self.dos_path(&name, true);
        Ok(self.in_cwd(path))
    }

    /// AH=3Ch creates (or empties) a file, 3Dh opens one (AL: read, write or both).
    fn dos_open(&mut self, r: &mut Registers, create: bool) -> Result<(), u16> {
        let path = self.dos_name(r)?;
        // O_WRONLY | O_CREAT | O_TRUNC, or the access of AL
        let flags = if create { 0o1101 } else { (r.ax & 3).min(2) as u64 };
        let descriptor = self.open_named(path, flags);
        if descriptor < 0 {
            return Err(dos_error(descriptor));
        }
        r.ax = descriptor as u16 + FIRST_FILE - 3;
        Ok(())
    }

    fn dos_close(&mut self, handle: u16) -> Result<(), u16> {
        if handle < FIRST_FILE {
            return Ok(());
        }
        let result = self.close((handle - FIRST_FILE + 3) as u64);
        if result < 0 { Err(dos_error(result)) } else { Ok(()) }
    }

    /// AH=3Fh reads and 40h writes CX bytes at DS:DX.
    fn dos_transfer(&mut self, r: &mut Registers, write: bool) -> Result<(), u16> {
        let descriptor = match r.bx {
            0..=2 => r.bx as u64,
            h if h >= FIRST_FILE => (h - FIRST_FILE + 3) as u64,
            _ => return Err(INVALID_HANDLE),
        };
        if r.cx == 0 {
            // writing nothing ends the file at the position
            if write && r.bx >= FIRST_FILE {
                let at = self.file(descriptor).map(|f| f.at() as u64).ok_or(INVALID_HANDLE)?;
                let result = self.truncate(descriptor, at);
                if result < 0 {
                    return Err(dos_error(result));
                }
            }
            r.ax = 0;
            return Ok(());
        }
        let length = r.cx as usize;
        let address = self.segment_address(r.ds, r.dx as u32, length, !write).ok_or(ACCESS_DENIED)?;
        let done = if write {
            self.write(descriptor, address, length as u64)
        } else {
            self.read(descriptor, address, length as u64)
        };
        if done < 0 {
            return Err(dos_error(done));
        }
        r.ax = done as u16;
        Ok(())
    }

    fn dos_delete(&mut self, r: &Registers) -> Result<(), u16> {
        let path = self.dos_name(r)?;
        match self.ask(Request::Remove(path)) {
            Ok(_) => Ok(()),
            Err(e) => Err(dos_error(Self::errno(e))),
        }
    }

    /// AH=42h: moves to CX:DX from the start, the position or the end; returns it in DX:AX.
    fn dos_seek(&mut self, r: &mut Registers, whence: u8) -> Result<(), u16> {
        if r.bx < FIRST_FILE {
            return Err(INVALID_HANDLE);
        }
        let offset = ((r.cx as u32) << 16 | r.dx as u32) as i32;
        let at = self.seek((r.bx - FIRST_FILE + 3) as u64, offset as i64 as u64, whence as u64);
        if at < 0 {
            return Err(dos_error(at));
        }
        (r.ax, r.dx) = (at as u16, (at >> 16) as u16);
        Ok(())
    }
}

/// Runs DOS function `ax`; None if it fails (`HFILE_ERROR` then).
fn run(call: &mut Call, ax: u16, bx: u16, cx: u16, at: At) -> Option<Registers> {
    let mut r = Registers { ax, bx, cx, dx: at.offset, ds: at.segment, es: 0, carry: false };
    call.process.dos(&mut r)?;
    (!r.carry).then_some(r)
}

const FAILED: u32 = 0xFFFF;

fn l_open(call: &mut Call) -> Option<u32> {
    let (mode, path) = (call.word(0)?, call.far(2)?);
    // the low bits are the access, as DOS takes them; the sharing bits are ignored
    Some(run(call, 0x3D00 | mode & 3, 0, 0, path).map_or(FAILED, |r| r.ax as u32))
}

fn l_create(call: &mut Call) -> Option<u32> {
    let (attributes, path) = (call.word(0)?, call.far(2)?);
    Some(run(call, 0x3C00, 0, attributes, path).map_or(FAILED, |r| r.ax as u32))
}

fn l_close(call: &mut Call) -> Option<u32> {
    let handle = call.word(0)?;
    Some(run(call, 0x3E00, handle, 0, At::default()).map_or(FAILED, |_| 0))
}

fn l_read(call: &mut Call) -> Option<u32> {
    let (count, buffer, handle) = (call.word(0)?, call.far(2)?, call.word(6)?);
    Some(run(call, 0x3F00, handle, count, buffer).map_or(FAILED, |r| r.ax as u32))
}

fn l_write(call: &mut Call) -> Option<u32> {
    let (count, buffer, handle) = (call.word(0)?, call.far(2)?, call.word(6)?);
    Some(run(call, 0x4000, handle, count, buffer).map_or(FAILED, |r| r.ax as u32))
}

/// _llseek(file, offset, origin): the new position.
fn l_seek(call: &mut Call) -> Option<u32> {
    let (whence, offset, handle) = (call.word(0)?, call.long(2)?, call.word(6)?);
    if whence > 2 {
        return Some(u32::MAX);
    }
    let at = At { segment: 0, offset: offset as u16 };
    let found = run(call, 0x4200 | whence, handle, (offset >> 16) as u16, at);
    Some(found.map_or(u32::MAX, |r| (r.dx as u32) << 16 | r.ax as u32))
}

/// AH=2Ah: the date; AH=2Ch: the time.
fn dos_clock(r: &mut Registers, function: u8) {
    let stamp = crate::clock::dos_stamp();
    let (date, time) = ((stamp >> 16) as u16, stamp as u16);
    let (year, month, day) = (1980 + (date >> 9), date >> 5 & 15, date & 31);
    if function == 0x2A {
        // day of the week (Sakamoto), 0: Sunday
        let shift = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4][(month.clamp(1, 12) - 1) as usize];
        let y = year - (month < 3) as u16;
        let weekday = (y + y / 4 - y / 100 + y / 400 + shift + day) % 7;
        (r.ax, r.cx, r.dx) = (r.ax & 0xFF00 | weekday, year, month << 8 | day);
    } else {
        (r.cx, r.dx) = ((time >> 11) << 8 | time >> 5 & 63, (time & 31) << 9);
    }
}
