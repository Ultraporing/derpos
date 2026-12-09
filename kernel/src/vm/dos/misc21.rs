//! The rarer INT 21h functions: disk space, country information, file dates, directories, rename, extended open.
//! They answer like a DOS 5 with one disk would, so that programs that ask do not stop.

use super::int21::{ACCESS_DENIED, FILE_NOT_FOUND};
use super::{Dos, File, Host};
use crate::vm::Reg;
use alloc::string::String;

/// A byte of the intra-application area of the BIOS data area: the "DOS busy" flag, always 0.
const INDOS_AT: u16 = 0x00F1;

impl<H: Host> Dos<H> {
    /// True if `function` was one of these.
    pub(super) fn dos_extra(&mut self, function: u8) -> bool {
        match function {
            0x0D | 0x2E | 0x50 | 0x67 | 0x2B | 0x2D | 0x68 | 0x6A => {
                if matches!(function, 0x68 | 0x6A) {
                    let handle = self.handle();
                    self.commit(handle);
                }
                if matches!(function, 0x2B | 0x2D) {
                    self.set_al(0); // accepted (the clock is the host's)
                }
                self.done();
            }
            0x1B | 0x1C => {
                self.set_al(4); // sectors per cluster
                self.put(Reg::Cx, 512);
                self.put(Reg::Dx, 32_000);
                self.put(Reg::Ds, 0x40);
                self.put(Reg::Bx, 0x00F0);
                if let Some(media) = self.guest(0x40, 0x00F0, 1) {
                    media[0] = 0xF8;
                }
            }
            0x34 => {
                self.put(Reg::Es, 0x40);
                self.put(Reg::Bx, INDOS_AT);
            }
            0x36 => {
                self.put(Reg::Ax, 4);
                self.put(Reg::Bx, 30_000);
                self.put(Reg::Cx, 512);
                self.put(Reg::Dx, 32_000);
            }
            0x37 => {
                if self.al() == 0 {
                    self.set_al(0);
                    self.put(Reg::Dx, b'/' as u16);
                }
            }
            0x38 => self.country(),
            0x39 | 0x3A => match self.path() {
                Some(path) if function == 0x39 && self.host.make_dir(&path) => self.done(),
                Some(path) if function == 0x3A && self.host.remove_file(&path) => self.done(),
                _ => self.fail(ACCESS_DENIED),
            },
            0x54 => self.set_al(0),
            0x56 => {
                let (ds, dx, es, di) = (self.reg(Reg::Ds), self.reg(Reg::Dx), self.reg(Reg::Es), self.reg(Reg::Di));
                match (self.path_at(ds, dx), self.path_at(es, di)) {
                    (Some(from), Some(to)) if self.host.rename(&from, &to) => self.done(),
                    _ => self.fail(ACCESS_DENIED),
                }
            }
            0x57 => {
                if self.al() == 0 {
                    self.put(Reg::Cx, 0); // 00:00:00
                    self.put(Reg::Dx, 0x1A21); // 1993-01-01
                }
                self.done();
            }
            0x5B => {
                match self.path() {
                    None => self.fail(FILE_NOT_FOUND),
                    Some(path) if self.host.read_file(&path).is_some() => self.fail(80), // file exists
                    Some(_) => self.open(true),
                }
            }
            0x66 => {
                if self.al() == 1 {
                    self.put(Reg::Bx, 437);
                    self.put(Reg::Dx, 437);
                }
                self.done();
            }
            0x6C => self.extended_open(),
            _ => return false,
        }
        true
    }

    /// Puts the current directory before a relative name and resolves "." and "..".
    pub(super) fn in_current_directory(&self, name: &str) -> String {
        if self.cwd.is_empty() && !name.contains("..") {
            return String::from(name);
        }
        let absolute = name.starts_with('/');
        let mut parts: alloc::vec::Vec<&str> =
            if absolute { alloc::vec::Vec::new() } else { self.cwd.split('/').filter(|p| !p.is_empty()).collect() };
        for part in name.split('/').filter(|p| !p.is_empty() && *p != ".") {
            if part == ".." {
                parts.pop();
            } else {
                parts.push(part);
            }
        }
        let joined = parts.join("/");
        if absolute { alloc::format!("/{joined}") } else { joined }
    }

    /// 3Bh: only a directory that exists can become the current one.
    pub(super) fn change_directory(&mut self) {
        let Some(path) = self.path() else { return self.fail(3) };
        let target = if path.is_empty() { String::from(".") } else { path.clone() };
        if self.host.list_dir(&target).is_none() {
            return self.fail(3);
        }
        // `path` already includes the old current directory; keep it relative to the root
        self.cwd = path.trim_matches('/').into();
        self.done();
    }

    fn commit(&mut self, handle: usize) {
        let _ = handle; // files go to the volume when they are closed
    }

    /// AL=0: the country information of the United States, at ds:dx.
    fn country(&mut self) {
        if self.al() != 0 {
            return self.fail(2);
        }
        let (segment, offset) = (self.reg(Reg::Ds), self.reg(Reg::Dx));
        if let Some(info) = self.client(segment, offset, 34) {
            info.fill(0);
            info[2] = b'$';
            info[7] = b',';
            info[9] = b'.';
            info[11] = b'-';
            info[13] = b':';
            info[16] = 2; // digits after the decimal point
            info[17] = 1; // 24 hour clock
            info[22] = b',';
        }
        self.put(Reg::Bx, 1);
        self.done();
    }

    /// 6Ch: open or create with the action in DX (1 open, 2 truncate, 16 create); the name is at ds:si.
    fn extended_open(&mut self) {
        let (ds, si, action) = (self.reg(Reg::Ds), self.reg(Reg::Si), self.reg(Reg::Dx));
        let Some(path) = self.path_at(ds, si) else { return self.fail(FILE_NOT_FOUND) };
        let exists = self.host.read_file(&path).is_some();
        let result = match (exists, action & 0x13) {
            (true, a) if a & 2 != 0 => 3,     // replaced
            (true, a) if a & 1 != 0 => 1,     // opened
            (false, a) if a & 0x10 != 0 => 2, // created
            (true, _) => return self.fail(80),
            (false, _) => return self.fail(FILE_NOT_FOUND),
        };
        let mode = self.reg(Reg::Bx);
        let Some(handle) = (3..self.files.len()).find(|&i| self.files[i].is_none()) else { return self.fail(4) };
        let data = if result == 1 { self.host.read_file(&path).unwrap_or_default() } else { alloc::vec::Vec::new() };
        if result != 1 && !self.host.write_file(&path, &[]) {
            return self.fail(ACCESS_DENIED);
        }
        self.files[handle] =
            Some(File { data, position: 0, path, writable: mode & 3 != 0 || result != 1, dirty: false });
        self.put(Reg::Ax, handle as u16);
        self.put(Reg::Cx, result);
        self.done();
    }
}
