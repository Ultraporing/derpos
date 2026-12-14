//! Operations on files and folders by name, and what handles know about their size and place.

use super::*;
use find::attributes_of;

/// How much `CopyFile` moves at a time.
const COPY_CHUNK: usize = 1 << 20;

/// The Windows error code of a system call error number.
fn windows_error(errno: i64) -> u32 {
    match errno {
        ENOENT => 2,
        EEXIST => 183,
        -30 => 19,  // read-only volume
        -39 => 145, // folder not empty
        _ => 5,
    }
}

impl Process {
    /// TRUE for 0, else FALSE with the Windows error of the system call error.
    fn finish(&mut self, result: Result<(), i64>) -> Done {
        match result {
            Ok(()) => Done::Return(1),
            Err(errno) => self.failed(windows_error(errno)),
        }
    }

    fn failed(&mut self, error: u32) -> Done {
        self.win_error = error;
        Done::Return(0)
    }

    /// The path argument at `address` as DerpOS knows it.
    fn named(&mut self, address: u64, wide: bool) -> Result<String, i64> {
        let path = self.text_of(address, -1, wide).filter(|p| !p.is_empty()).ok_or(ENOENT)?;
        Ok(self.dos_path(&path, true))
    }

    fn request(&mut self, request: Request) -> Result<Vec<u8>, i64> {
        self.ask(request).map_err(Process::errno)
    }

    /// `DeleteFile` (a file) or `RemoveDirectory` (an empty folder).
    fn remove_named(&mut self, address: u64, wide: bool, folder: bool) -> Done {
        let result = self.named(address, wide).and_then(|path| {
            let (kind, _) = self.lookup(&path)?;
            if (kind == b'd') != folder {
                return Ok(Some(if folder { 267 } else { 5 }));
            }
            self.request(Request::Remove(path)).map(|_| None)
        });
        match result {
            Ok(Some(error)) => self.failed(error),
            Ok(None) => Done::Return(1),
            Err(errno) => self.finish(Err(errno)),
        }
    }

    fn move_file(&mut self, from: u64, to: u64, wide: bool, replace: bool) -> Done {
        let result = self.named(from, wide).and_then(|from| {
            let to = self.named(to, wide)?;
            let (kind, _) = self.lookup(&from)?;
            // renaming to the same file with another case is not replacing it
            if !from.eq_ignore_ascii_case(&to)
                && let Ok((existing, _)) = self.lookup(&to)
            {
                if !replace || existing == b'd' || kind == b'd' {
                    return Err(EEXIST);
                }
                self.request(Request::Remove(to.clone()))?;
            }
            self.request(Request::Rename(from, to)).map(|_| ())
        });
        self.finish(result)
    }

    /// `CopyFile`: in chunks, so that a big file does not have to fit into memory.
    fn copy_file(&mut self, from: u64, to: u64, wide: bool, only_new: bool) -> Done {
        let paths = self.named(from, wide).and_then(|from| Ok((from, self.named(to, wide)?)));
        let (from, to) = match paths {
            Ok(paths) => paths,
            Err(errno) => return self.finish(Err(errno)),
        };
        if from.eq_ignore_ascii_case(&to) {
            return self.failed(32);
        }
        match self.lookup(&from) {
            Ok((b'd', _)) => return self.failed(5),
            Ok(_) => {}
            Err(errno) => return self.finish(Err(errno)),
        }
        if only_new && self.lookup(&to).is_ok() {
            return self.failed(80);
        }
        let result = self.request(Request::Store(to.clone(), Vec::new())).and_then(|_| {
            let mut at = 0u64;
            loop {
                let chunk = self.request(Request::ReadAt(from.clone(), at, COPY_CHUNK))?;
                let length = chunk.len();
                if length > 0 {
                    self.request(Request::WriteAt(to.clone(), at, chunk))?;
                }
                at += length as u64;
                if length < COPY_CHUNK {
                    return Ok(());
                }
            }
        });
        self.finish(result)
    }

    /// `GetFileAttributes`: INVALID_FILE_ATTRIBUTES if there is nothing of that name.
    fn attributes(&mut self, address: u64, wide: bool) -> Result<(u32, u64), i64> {
        let path = self.named(address, wide)?;
        let (kind, size) = self.lookup(&path)?;
        Ok((attributes_of(kind), if kind == b'd' { 0 } else { size }))
    }

    /// Stores what was written to a file so far, as `FlushFileBuffers` promises.
    fn flush(&mut self, descriptor: u64) -> Result<(), i64> {
        let file = self.file(descriptor).ok_or(EBADF)?;
        // a file opened by range is on the volume already
        if !file.writing || file.ranged.is_some() {
            return Ok(());
        }
        let (path, data) = (file.path.clone(), file.data.clone());
        self.request(Request::Store(path, data)).map(|_| ())
    }

    /// The text of `GetTempPath`: the installation's folder for temporary files, else the root of the volume.
    fn temp_path(&mut self) -> String {
        let temp = self.variable("temp").map(|t| alloc::format!("{t}\\"));
        temp.unwrap_or_else(|| String::from("C:\\"))
    }
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let wide = name.ends_with('W');
    let fd = |handle: u64| handle.wrapping_sub(HANDLE_BASE);
    match name {
        "CreateDirectoryA" | "CreateDirectoryW" => {
            let result = p.named(a[0], wide).and_then(|path| {
                if p.lookup(&path).is_ok() {
                    return Err(EEXIST);
                }
                p.request(Request::Mkdir(path)).map(|_| ())
            });
            p.finish(result)
        }
        "DeleteFileA" | "DeleteFileW" => p.remove_named(a[0], wide, false),
        "RemoveDirectoryA" | "RemoveDirectoryW" => p.remove_named(a[0], wide, true),
        "MoveFileA" | "MoveFileW" => p.move_file(a[0], a[1], wide, false),
        // MOVEFILE_REPLACE_EXISTING is 1
        "MoveFileExA" | "MoveFileExW" => p.move_file(a[0], a[1], wide, a[2] & 1 != 0),
        "CopyFileA" | "CopyFileW" => p.copy_file(a[0], a[1], wide, a[2] as u32 != 0),
        "GetFileAttributesA" | "GetFileAttributesW" => match p.attributes(a[0], wide) {
            Ok((attributes, _)) => Done::Return(attributes as u64),
            Err(errno) => {
                p.win_error = windows_error(errno);
                Done::Return(0xFFFF_FFFF)
            }
        },
        // GetFileAttributesEx(name, level, &data): attributes, three times (not known) and the size
        "GetFileAttributesExA" | "GetFileAttributesExW" => match p.attributes(a[0], wide) {
            Ok((attributes, size)) if p.accessible(a[2], 36, true) => {
                let mut data = [0u8; 36];
                data[0..4].copy_from_slice(&attributes.to_le_bytes());
                data[28..32].copy_from_slice(&((size >> 32) as u32).to_le_bytes());
                data[32..36].copy_from_slice(&(size as u32).to_le_bytes());
                unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), a[2] as *mut u8, 36) }
                Done::Return(1)
            }
            Ok(_) => p.failed(87),
            Err(errno) => p.finish(Err(errno)),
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
                    1 => f.at as i64,
                    2 => f.len() as i64,
                    _ => return None,
                };
                let at = base.checked_add(a[1] as i64).filter(|&at| at >= 0)?;
                f.at = at as usize;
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
                let length = p.peek64(a[2]);
                match p.truncate(fd(a[0]), length) {
                    0 => Done::Return(1),
                    _ => p.failed(5),
                }
            }
            _ => p.failed(87),
        },
        "SetEndOfFile" => match p.file(fd(a[0])).map(|f| f.at as u64) {
            Some(at) if p.truncate(fd(a[0]), at) == 0 => Done::Return(1),
            Some(_) => p.failed(5),
            None => p.failed(6),
        },
        "FlushFileBuffers" => {
            let result = p.flush(fd(a[0]));
            p.finish(result)
        }
        // GetTempPath(size, buffer): the length without NUL, or with it if the buffer is too small
        "GetTempPathA" | "GetTempPathW" => {
            let path = p.temp_path();
            let size = a[0] & 0xFFFF_FFFF;
            let needed = if wide {
                p.put_wide(a[1], size, &path)
            } else {
                let needed = path.len() as u64 + 1;
                if size >= needed && p.accessible(a[1], needed, true) {
                    unsafe {
                        core::ptr::copy_nonoverlapping(path.as_ptr(), a[1] as *mut u8, path.len());
                        *(a[1] as *mut u8).add(path.len()) = 0;
                    }
                }
                needed
            };
            Done::Return(if size >= needed { needed - 1 } else { needed })
        }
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
