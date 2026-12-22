//! Operations on files and folders by name, and what handles know about their size and place.

use super::*;
use find::{attributes_of, put_attributes};

/// The Windows error code of a system call error number.
pub(super) fn windows_error(errno: i64) -> u32 {
    match errno {
        ENOENT => 2,
        EEXIST => 183,
        -30 => 19,  // read-only volume
        -39 => 145, // folder not empty
        _ => 5,
    }
}

/// A result that already carries the Windows error code.
type Outcome = Result<(), u32>;

/// What `Request::Same` answers for one spelling and for spellings that differ only in case.
const SAME: u8 = 2;
const SAME_BUT_CASE: u8 = 1;

impl Process {
    /// TRUE, or FALSE with the Windows error.
    fn done(&mut self, result: Outcome) -> Done {
        match result {
            Ok(()) => Done::Return(1),
            Err(error) => self.failed(error),
        }
    }

    fn failed(&mut self, error: u32) -> Done {
        self.set_error(error);
        Done::Return(0)
    }

    /// The path argument at `address` as DerpOS knows it.
    fn named(&mut self, address: u64, wide: bool) -> Result<String, u32> {
        let path = self.text_of(address, -1, wide).filter(|p| !p.is_empty()).ok_or(2u32)?;
        Ok(self.user_path(&path, true))
    }

    fn request(&mut self, request: Request) -> Result<Vec<u8>, u32> {
        self.ask(request).map_err(|e| windows_error(Process::errno(e)))
    }

    /// The kind ('d' or 'f') of what is there.
    fn kind_of(&mut self, path: &str) -> Result<u8, u32> {
        self.lookup(path).map(|(kind, _)| kind).map_err(windows_error)
    }

    fn same_place(&mut self, a: &str, b: &str) -> Result<u8, u32> {
        Ok(self.request(Request::Same(a.into(), b.into()))?.first().copied().unwrap_or(0))
    }

    /// The descriptors of the files the program has open for writing under this name.
    fn writers(&mut self, path: &str) -> Result<Vec<u64>, u32> {
        let open: Vec<(u64, String)> = (3..)
            .zip(&self.files)
            .filter_map(|(d, f)| f.as_ref().filter(|f| f.writing).map(|f| (d, f.path.clone())))
            .collect();
        let mut writers = Vec::new();
        for (descriptor, other) in open {
            if self.same_place(path, &other)? != 0 {
                writers.push(descriptor);
            }
        }
        Ok(writers)
    }

    /// An open file would be written back under its old name at close: it cannot be removed or renamed meanwhile.
    fn not_in_use(&mut self, path: &str) -> Outcome {
        if self.writers(path)?.is_empty() { Ok(()) } else { Err(32) }
    }

    /// Stores what was written to a file so far, as `FlushFileBuffers` promises.
    pub(super) fn flush(&mut self, descriptor: u64) -> Outcome {
        let file = self.file(descriptor).ok_or(6u32)?;
        // a file opened by range is on the volume already
        if !file.writing || file.ranged.is_some() {
            return Ok(());
        }
        let (path, data) = (file.path.clone(), file.data.clone());
        self.request(Request::Store(path, data)).map(|_| ())
    }

    /// `DeleteFile` (a file) or `RemoveDirectory` (an empty folder).
    fn remove_named(&mut self, address: u64, wide: bool, folder: bool) -> Outcome {
        let path = self.named(address, wide)?;
        if (self.kind_of(&path)? == b'd') != folder {
            return Err(if folder { 267 } else { 5 });
        }
        self.not_in_use(&path)?;
        self.request(Request::Remove(path)).map(|_| ())
    }

    /// Does `make` for a target that may exist: the old one is set aside first, removed when `make` succeeded and put
    /// back when it did not, so that nothing is lost on the way.
    fn replacing(&mut self, to: &str, make: impl FnOnce(&mut Process) -> Outcome) -> Outcome {
        if self.lookup(to).is_err() {
            return make(self);
        }
        self.not_in_use(to)?;
        let aside = alloc::format!("{to}.~old");
        if self.lookup(&aside).is_ok() {
            return Err(183);
        }
        self.request(Request::Rename(to.into(), aside.clone()))?;
        match make(self) {
            Ok(()) => self.request(Request::Remove(aside)).map(|_| ()),
            Err(error) => {
                // a copy that failed half way is in the way of the old file
                if self.lookup(to).is_ok() {
                    let _ = self.request(Request::Remove(to.into()));
                }
                let _ = self.request(Request::Rename(aside, to.into()));
                Err(error)
            }
        }
    }

    /// Renames; to another volume a file is copied and then removed, if the caller allows that.
    fn rename_or_copy(&mut self, from: String, to: String, kind: u8, may_copy: bool) -> Outcome {
        match self.ask(Request::Rename(from.clone(), to.clone())) {
            Ok(_) => Ok(()),
            Err("cannot move between volumes") => {
                if !may_copy || kind == b'd' {
                    return Err(17);
                }
                self.request(Request::Copy(from.clone(), to))?;
                self.request(Request::Remove(from)).map(|_| ())
            }
            Err(e) => Err(windows_error(Process::errno(e))),
        }
    }

    /// Renames where only the case differs: by way of another name, as the file systems see one and the same file.
    fn recase(&mut self, from: String, to: String) -> Outcome {
        let between = alloc::format!("{from}.~case");
        if self.lookup(&between).is_ok() {
            return Err(183);
        }
        self.request(Request::Rename(from.clone(), between.clone()))?;
        let result = self.request(Request::Rename(between.clone(), to)).map(|_| ());
        if result.is_err() {
            let _ = self.request(Request::Rename(between, from));
        }
        result
    }

    fn move_file(&mut self, from: u64, to: u64, wide: bool, replace: bool, may_copy: bool) -> Outcome {
        let (from, to) = (self.named(from, wide)?, self.named(to, wide)?);
        let kind = self.kind_of(&from)?;
        self.not_in_use(&from)?;
        match self.same_place(&from, &to)? {
            SAME => Ok(()),
            SAME_BUT_CASE => self.recase(from, to),
            _ => {
                if let Ok((existing, _)) = self.lookup(&to) {
                    if !replace {
                        return Err(183);
                    }
                    if existing == b'd' || kind == b'd' {
                        return Err(5);
                    }
                }
                let target = to.clone();
                self.replacing(&target, |p| p.rename_or_copy(from, to, kind, may_copy))
            }
        }
    }

    fn copy_file(&mut self, from: u64, to: u64, wide: bool, only_new: bool) -> Outcome {
        let (from, to) = (self.named(from, wide)?, self.named(to, wide)?);
        if self.same_place(&from, &to)? != 0 {
            return Err(32);
        }
        // what the program has written but not closed is part of the file
        for descriptor in self.writers(&from)? {
            self.flush(descriptor)?;
        }
        if self.kind_of(&from)? == b'd' {
            return Err(5);
        }
        match self.lookup(&to) {
            Ok(_) if only_new => return Err(80),
            Ok((b'd', _)) => return Err(5),
            _ => {}
        }
        let target = to.clone();
        self.replacing(&target, |p| p.request(Request::Copy(from, to)).map(|_| ()))
    }

    /// Kind and size for `GetFileAttributes`.
    fn attributes(&mut self, address: u64, wide: bool) -> Result<(u32, u64), u32> {
        let path = self.named(address, wide)?;
        // the root of another drive has no folder above it to be looked up in
        let root = crate::files::route::split_volume(path.trim_end_matches('/')).is_some_and(|(_, rest)| rest == "/");
        if root {
            self.request(Request::List(path))?;
            return Ok((attributes_of(b'd'), 0));
        }
        let (kind, size) = self.lookup(&path).map_err(windows_error)?;
        Ok((attributes_of(kind), if kind == b'd' { 0 } else { size }))
    }

    /// The text of `GetTempPath`: the installation's folder for temporary files, else the root of the volume.
    fn temp_path(&mut self) -> String {
        let temp = self.variable("temp").map(|t| alloc::format!("{t}\\"));
        // without a user the installation's own temp folder: its root is closed to programs
        temp.unwrap_or_else(|| match self.variable("systemroot") {
            Some(root) => alloc::format!("{root}\\Temp\\"),
            None => String::from("C:\\"),
        })
    }

    /// `GetTempPath(size, buffer)`: the length written without NUL, or with it the length needed.
    fn get_temp_path(&mut self, size: u64, buffer: u64, wide: bool) -> u64 {
        let path = self.temp_path();
        if wide {
            let needed = path.encode_utf16().count() as u64 + 1;
            if size >= needed && !self.accessible(buffer, needed * 2, true) {
                self.set_error(87);
                return 0;
            }
            return self.put_wide(buffer, size, &path);
        }
        let needed = path.len() as u64 + 1;
        if size < needed {
            return needed;
        }
        if !self.accessible(buffer, needed, true) {
            self.set_error(87);
            return 0;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(path.as_ptr(), buffer as *mut u8, path.len());
            *(buffer as *mut u8).add(path.len()) = 0;
        }
        needed - 1
    }
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let wide = name.ends_with('W');
    let fd = |handle: u64| handle.wrapping_sub(HANDLE_BASE);
    match name {
        "CreateDirectoryA" | "CreateDirectoryW" => {
            let result = p.named(a[0], wide).and_then(|path| {
                if p.lookup(&path).is_ok() {
                    return Err(183);
                }
                p.request(Request::Mkdir(path)).map(|_| ())
            });
            p.done(result)
        }
        "DeleteFileA" | "DeleteFileW" => {
            let result = p.remove_named(a[0], wide, false);
            p.done(result)
        }
        "RemoveDirectoryA" | "RemoveDirectoryW" => {
            let result = p.remove_named(a[0], wide, true);
            p.done(result)
        }
        "MoveFileA" | "MoveFileW" => {
            let result = p.move_file(a[0], a[1], wide, false, true);
            p.done(result)
        }
        // MOVEFILE_REPLACE_EXISTING is 1, MOVEFILE_COPY_ALLOWED is 2
        "MoveFileExA" | "MoveFileExW" => {
            let result = p.move_file(a[0], a[1], wide, a[2] & 1 != 0, a[2] & 2 != 0);
            p.done(result)
        }
        "CopyFileA" | "CopyFileW" => {
            let result = p.copy_file(a[0], a[1], wide, a[2] as u32 != 0);
            p.done(result)
        }
        "GetFileAttributesA" | "GetFileAttributesW" => match p.attributes(a[0], wide) {
            Ok((attributes, _)) => Done::Return(attributes as u64),
            Err(error) => {
                p.set_error(error);
                Done::Return(0xFFFF_FFFF)
            }
        },
        // GetFileAttributesEx(name, level, &data): attributes, three times (not known) and the size
        "GetFileAttributesExA" | "GetFileAttributesExW" => match p.attributes(a[0], wide) {
            Ok((attributes, size)) if p.accessible(a[2], 36, true) => {
                let mut data = [0u8; 36];
                put_attributes(&mut data, attributes, size);
                unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), a[2] as *mut u8, 36) }
                Done::Return(1)
            }
            Ok(_) => p.failed(87),
            Err(error) => p.failed(error),
        },
        "GetFileSizeEx" => match p.file(fd(a[0])).filter(|f| !f.dir && f.pipe.is_none()).map(|f| f.len()) {
            Some(size) => {
                p.store_qword(a[1], size);
                Done::Return(1)
            }
            None => p.failed(6),
        },
        // SetFilePointerEx(handle, distance, &new, from): from the start, the current place or the end
        "SetFilePointerEx" => {
            let place = p.file(fd(a[0])).filter(|f| !f.dir && f.pipe.is_none()).and_then(|f| {
                let base = match a[3] as u32 {
                    0 => 0,
                    1 => f.at() as i64,
                    2 => f.len() as i64,
                    _ => return None,
                };
                let at = base.checked_add(a[1] as i64).filter(|&at| at >= 0)?;
                f.set_at(at as usize);
                Some(at as u64)
            });
            match place {
                Some(at) => {
                    p.store_qword(a[2], at);
                    Done::Return(1)
                }
                None => p.failed(87),
            }
        }
        // SetFileInformationByHandle(handle, class, info, size): end of file (6); times and attributes (0) are not
        // kept; anything else is refused, so that the caller does not believe it happened
        "SetFileInformationByHandle" => match a[1] as u32 {
            0 => Done::Return(1),
            6 if a[3] as u32 >= 8 => {
                if !p.accessible(a[2], 8, false) {
                    return p.failed(998);
                }
                let length = p.peek64(a[2]);
                match p.truncate(fd(a[0]), length) {
                    0 => Done::Return(1),
                    _ => p.failed(5),
                }
            }
            _ => p.failed(87),
        },
        "SetEndOfFile" => match p.file(fd(a[0])).map(|f| f.at() as u64) {
            Some(at) if p.truncate(fd(a[0]), at) == 0 => Done::Return(1),
            Some(_) => p.failed(5),
            None => p.failed(6),
        },
        "FlushFileBuffers" => {
            let result = p.flush(fd(a[0]));
            p.done(result)
        }
        "GetTempPathA" | "GetTempPathW" => Done::Return(p.get_temp_path(a[0] & 0xFFFF_FFFF, a[1], wide)),
        // GetDriveType(root): a fixed disk for the letters this Windows has, else no such folder
        "GetDriveTypeA" | "GetDriveTypeW" => {
            let root = p.text_of(a[0], -1, wide).unwrap_or_default();
            let letter = root.chars().next().map_or('C', |c| c.to_ascii_uppercase());
            let known = letter.is_ascii_uppercase() && p.drive_mask() >> (letter as u32 - 'A' as u32) & 1 != 0;
            Done::Return(if known { 3 } else { 1 })
        }
        "GetLogicalDrives" => Done::Return(p.drive_mask() as u64),
        _ => Done::Next,
    }
}
