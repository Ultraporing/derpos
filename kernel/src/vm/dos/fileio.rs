//! INT 21h files: open, create, read, write, seek, close, delete and directory search (4Eh, 4Fh). A file is held
//! whole in memory while it is open; what a program wrote goes to the host when the file is closed (or the
//! program ends), and fails there if the volume is read only.

use super::int21::{ACCESS_DENIED, BAD_HANDLE, FILE_NOT_FOUND, INVALID_FUNCTION};
use super::{Dos, File, Host, MAX_FILE};
use crate::vm::Reg;
use alloc::string::String;
use alloc::vec::Vec;

/// An entry of a directory search: name in DOS form, size, is a directory.
pub struct Found {
    pub name: String,
    pub size: u32,
    pub directory: bool,
}

impl<H: Host> Dos<H> {
    fn free_handle(&self) -> Option<usize> {
        (3..self.files.len()).find(|&i| self.files[i].is_none())
    }

    pub(super) fn open(&mut self, create: bool) {
        let Some(path) = self.path() else { return self.fail(FILE_NOT_FOUND) };
        let Some(handle) = self.free_handle() else { return self.fail(4) }; // too many open files
        let file = if create {
            // create or empty the file: it must be possible at all, so the host is asked right away
            if !self.host.write_file(&path, &[]) {
                return self.fail(ACCESS_DENIED);
            }
            File { data: Vec::new(), position: 0, path, writable: true, dirty: false }
        } else {
            let Some(data) = self.host.read_file(&path).filter(|d| d.len() <= MAX_FILE) else {
                return self.fail(FILE_NOT_FOUND);
            };
            File { data, position: 0, path, writable: self.al() & 3 != 0, dirty: false }
        };
        self.files[handle] = Some(file);
        self.put(Reg::Ax, handle as u16);
        self.done();
    }

    /// Hands a changed file to the host.
    fn flush(&mut self, handle: usize) -> bool {
        let Some(Some(file)) = self.files.get_mut(handle) else { return false };
        if !file.dirty {
            return true;
        }
        let (path, data) = (file.path.clone(), core::mem::take(&mut file.data));
        let ok = self.host.write_file(&path, &data);
        if let Some(Some(file)) = self.files.get_mut(handle) {
            file.data = data;
            file.dirty = !ok;
        }
        ok
    }

    /// At the end of the program: whatever is still open is written.
    pub(super) fn flush_all(&mut self) {
        for handle in 3..self.files.len() {
            self.flush(handle);
        }
    }

    pub(super) fn close(&mut self) {
        let handle = self.handle();
        if handle < 3 {
            return self.done();
        }
        if !self.files.get(handle).is_some_and(Option::is_some) {
            return self.fail(BAD_HANDLE);
        }
        let ok = self.flush(handle);
        self.files[handle] = None;
        if ok { self.done() } else { self.fail(ACCESS_DENIED) }
    }

    pub(super) fn read(&mut self) {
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
                if let Some(slot) = self.client(segment, offset.wrapping_add(got as u16), 1) {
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
        // a position behind the end (a seek may set it) reads nothing
        let start = file.position.min(file.data.len());
        let chunk = file.data[start..start + n].to_vec();
        match self.client(segment, offset, n) {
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

    pub(super) fn write(&mut self) {
        let (handle, count) = (self.handle(), self.reg(Reg::Cx) as usize);
        let (segment, offset) = (self.reg(Reg::Ds), self.reg(Reg::Dx));
        let Some(text) = self.client(segment, offset, count).map(|t| t.to_vec()) else {
            return self.fail(ACCESS_DENIED);
        };
        if handle == 1 || handle == 2 {
            self.out(&text);
            self.put(Reg::Ax, count as u16);
            return self.done();
        }
        let Some(Some(file)) = self.files.get_mut(handle) else { return self.fail(BAD_HANDLE) };
        if !file.writable || file.position + count > MAX_FILE {
            return self.fail(ACCESS_DENIED);
        }
        if count == 0 {
            file.data.truncate(file.position); // a write of nothing cuts the file at the position
        } else {
            if file.data.len() < file.position {
                file.data.resize(file.position, 0);
            }
            let end = file.position + count;
            if file.data.len() < end {
                file.data.resize(end, 0);
            }
            file.data[file.position..end].copy_from_slice(&text);
            file.position = end;
        }
        file.dirty = true;
        self.put(Reg::Ax, count as u16);
        self.done();
    }

    pub(super) fn seek(&mut self) {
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
        let position = (base + delta).clamp(0, MAX_FILE as i64) as usize;
        file.position = position;
        self.put(Reg::Dx, (position >> 16) as u16);
        self.put(Reg::Ax, position as u16);
        self.done();
    }

    pub(super) fn delete(&mut self) {
        let Some(path) = self.path() else { return self.fail(FILE_NOT_FOUND) };
        if self.host.remove_file(&path) {
            self.done();
        } else {
            self.fail(FILE_NOT_FOUND);
        }
    }

    /// 4Eh starts a search (pattern at ds:dx), 4Fh goes on; the answer is written to the DTA.
    pub(super) fn find(&mut self, first: bool) {
        if first {
            let Some(pattern) = self.path() else { return self.fail(FILE_NOT_FOUND) };
            let (dir, glob) = match pattern.rfind('/') {
                Some(at) => (&pattern[..at], &pattern[at + 1..]),
                None => ("", pattern.as_str()),
            };
            let dir = if dir.is_empty() { String::from(".") } else { String::from(dir) };
            let Some(entries) = self.host.list_dir(&dir) else { return self.fail(3) }; // path not found
            self.search = entries.into_iter().filter(|e| matches(glob, &e.name)).collect();
        }
        if self.search.is_empty() {
            return self.fail(18); // no more files
        }
        let found = self.search.remove(0);
        let (segment, offset) = self.dta;
        if let Some(dta) = self.client(segment, offset, 43) {
            dta[0x15] = if found.directory { 0x10 } else { 0x20 };
            dta[0x16..0x1A].copy_from_slice(&[0, 0, 0x21, 0]); // 00:00:00 on 1980-01-01
            dta[0x1A..0x1E].copy_from_slice(&found.size.to_le_bytes());
            let name = found.name.as_bytes();
            dta[0x1E..0x1E + name.len()].copy_from_slice(name);
            dta[0x1E + name.len()] = 0;
        }
        self.done();
    }
}

/// DOS wildcards (`*` and `?`) on a name, without regard to case; `*.*` takes every name.
fn matches(glob: &str, name: &str) -> bool {
    let glob = if glob == "*.*" { "*" } else { glob };
    fn go(g: &[u8], n: &[u8]) -> bool {
        match g.split_first() {
            None => n.is_empty(),
            Some((b'*', rest)) => (0..=n.len()).any(|skip| go(rest, &n[skip..])),
            Some((b'?', rest)) => !n.is_empty() && go(rest, &n[1..]),
            Some((c, rest)) => n.first().is_some_and(|x| x.eq_ignore_ascii_case(c)) && go(rest, &n[1..]),
        }
    }
    go(glob.as_bytes(), name.as_bytes())
}
