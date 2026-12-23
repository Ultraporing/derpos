//! Opening, stat, seek and close, and the file server requests.

use super::fileops::inode_of;
use super::*;

impl Process {
    /// Whether the program is held to its own folders where it writes (a Windows program of any kind).
    fn confined(&self) -> bool {
        self.windows || self.win16.is_some()
    }

    /// Hands a request to the thread in `run` and waits for the answer.
    pub(super) fn ask(&mut self, request: Request) -> Response {
        // a Windows program is held to its folders (files/winscope.rs)
        let changed = request.changes().first().map(|p| String::from(*p)).filter(|_| self.confined());
        let request = match &changed {
            Some(_) => Request::Guarded(self.own_program(), Box::new(request)),
            None => request,
        };
        while self.shared.asking.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            task::wait(key(&self.shared.asking), 1);
        }
        *self.shared.request.lock() = Some(request);
        task::wake(key(&self.shared.request));
        let response = loop {
            if let Some(response) = self.shared.response.lock().take() {
                break response;
            }
            task::wait(key(&self.shared.response), 1);
        };
        self.shared.asking.store(false, Ordering::Release);
        task::wake(key(&self.shared.asking));
        if let (Some(path), Err(error)) = (changed, &response) {
            self.write_refused(&path, error);
        }
        response
    }

    /// A NUL terminated UTF-8 path from user memory.
    pub(super) fn path(&mut self, address: u64) -> Option<String> {
        let mut bytes = Vec::new();
        for i in 0..1024 {
            let byte_at = self.translate(address.checked_add(i)?, false)?;
            match unsafe { *(byte_at as *const u8) } {
                0 => return String::from_utf8(bytes).ok().map(|p| self.in_cwd(p)),
                b => bytes.push(b),
            }
        }
        None
    }

    pub(super) fn open(&mut self, path: u64, flags: u64) -> i64 {
        let Some(path) = self.path(path) else { return EFAULT };
        self.open_named(path, flags)
    }

    pub(super) fn open_named(&mut self, path: String, flags: u64) -> i64 {
        let free = self.files.iter().position(Option::is_none).unwrap_or(self.files.len());
        if free >= OPEN_LIMIT {
            return EMFILE;
        }
        if flags & 0o200000 != 0 {
            // O_DIRECTORY: the listing, with . and .. first
            if flags & 3 != 0 {
                return EINVAL;
            }
            let listing = procfs::list(&path).or_else(|| evdev::listing(&path));
            let Ok(listing) = listing.map_or_else(|| self.list(&path), Ok) else { return ENOENT };
            let mut data = Vec::new();
            for dot in ["..", "."] {
                data.extend_from_slice(&[b'd', 0, 0, 0, 0, 0, 0, 0, 0, dot.len() as u8, 0]);
                data.extend_from_slice(dot.as_bytes());
            }
            for (name, kind, size) in &listing {
                data.push(*kind);
                data.extend_from_slice(&size.to_le_bytes());
                data.extend_from_slice(&(name.len() as u16).to_le_bytes());
                data.extend_from_slice(name.as_bytes());
            }
            let file = Some(OpenFile {
                pipe: None,
                device: None,
                path,
                data,
                at: Arc::default(),
                writing: false,
                dir: true,
                ranged: None,
                special: None,
            });
            return self.add_file(file, free);
        }
        if let Some(result) = self.open_device(&path, flags, free) {
            return result;
        }
        // reading, or writing a whole file (O_WRONLY, with O_CREAT, O_EXCL, O_TRUNC, O_APPEND)
        let writing = match flags & 3 {
            0 => false,
            1 | 2 => true,
            _ => return EINVAL,
        };
        // a write that would only fail when the file is stored is refused now
        if writing && self.confined() {
            match self.ask(Request::MayWrite(path.clone())) {
                Ok(_) => {}
                Err(error) => return Self::errno(error),
            }
        }
        // a file bigger than FILE_LIMIT that is not cut to zero stays on the volume
        if flags & 0x200 == 0 && procfs::file(&path).is_none() {
            if let Ok(size) =
                self.ask(Request::Stat(path.clone())).map(|b| u64::from_le_bytes(b.try_into().unwrap_or([0; 8])))
            {
                if size > FILE_LIMIT as u64 {
                    let at = if writing && flags & 0x400 != 0 { size as usize } else { 0 };
                    if writing && flags & 0xC0 == 0xC0 {
                        return EEXIST;
                    }
                    return self.add_file(
                        Some(OpenFile {
                            pipe: None,
                            device: None,
                            path,
                            data: Vec::new(),
                            at: Arc::new(AtomicUsize::new(at)),
                            writing,
                            dir: false,
                            ranged: Some(Arc::new(AtomicU64::new(size))),
                            special: None,
                        }),
                        free,
                    );
                }
            }
        }
        let data = if writing {
            let existing = if flags & 0x200 != 0 && flags & 0x80 == 0 {
                Some(Vec::new())
            } else {
                self.ask(Request::Load(path.clone())).ok()
            };
            match existing {
                Some(_) if flags & 0xC0 == 0xC0 => return EEXIST,
                Some(data) if data.len() <= FILE_LIMIT => {
                    if flags & 0x200 != 0 {
                        Vec::new()
                    } else {
                        data
                    }
                }
                Some(_) => return EFBIG,
                None if flags & 0x40 != 0 => Vec::new(),
                None => return ENOENT,
            }
        } else if let Some(data) = procfs::file(&path) {
            data
        } else {
            match self.ask(Request::Load(path.clone())) {
                Ok(data) if data.len() <= FILE_LIMIT => data,
                Ok(_) => return EFBIG,
                Err("not found") => return ENOENT,
                Err(_) => return EIO,
            }
        };
        let at = if writing && flags & 0x400 != 0 { data.len() } else { 0 };
        self.add_file(
            Some(OpenFile {
                pipe: None,
                device: None,
                path,
                data,
                at: Arc::new(AtomicUsize::new(at)),
                writing,
                dir: false,
                ranged: None,
                special: None,
            }),
            free,
        )
    }

    pub(super) fn add_file(&mut self, file: Option<OpenFile>, free: usize) -> i64 {
        self.set_inherit(free as u64 + 3, false); // a new handle is private until asked otherwise
        if free == self.files.len() {
            self.files.push(file);
        } else {
            self.files[free] = file;
        }
        free as i64 + 3
    }

    /// A directory's entries: (name, kind, size). Err is a system call error number.
    pub(super) fn list(&mut self, path: &str) -> Result<Vec<(String, u8, u64)>, i64> {
        let data = match self.ask(Request::List(path.into())) {
            Ok(data) => data,
            Err("not found") => return Err(ENOENT),
            Err(_) => return Err(EIO),
        };
        let (mut entries, mut at) = (Vec::new(), 0);
        while at + 11 <= data.len() {
            let length = u16::from_le_bytes([data[at + 9], data[at + 10]]) as usize;
            let name = data.get(at + 11..at + 11 + length).ok_or(EIO)?;
            entries.push((
                String::from_utf8_lossy(name).into_owned(),
                data[at],
                u64::from_le_bytes(data[at + 1..at + 9].try_into().unwrap()),
            ));
            at += 11 + length;
        }
        Ok(entries)
    }

    /// What `path` is, by looking in its directory: (kind, size).
    pub(super) fn lookup(&mut self, path: &str) -> Result<(u8, u64), i64> {
        if path.trim_end_matches('/') == "/proc" {
            return Ok((b'd', 0));
        }
        if let Some(data) = procfs::file(path) {
            return Ok((b'f', data.len() as u64));
        }
        let trimmed = path.trim_end_matches('/');
        let (parent, name) = match trimmed.rsplit_once('/') {
            Some(("", name)) => ("/", name),
            Some(split) => split,
            None => (".", trimmed),
        };
        if name.is_empty() || name == "." || name == ".." {
            return self.list(if name == ".." { path } else { parent }).map(|_| (b'd', 0));
        }
        let entries = self.list(parent)?;
        // exact match first; the Windows filesystems ignore case, so DerpOS does too if nothing else fits
        let found = entries
            .iter()
            .position(|e| e.0 == name)
            .or_else(|| entries.iter().position(|e| e.0.eq_ignore_ascii_case(name)));
        found.map(|i| (entries[i].1, entries[i].2)).ok_or(ENOENT)
    }

    /// `getdents64`: whole entries that fit, as Linux lays them out.
    pub(super) fn getdents(&mut self, descriptor: u64, address: u64, length: u64) -> i64 {
        let length = length.min(1 << 16) as usize;
        if !self.accessible(address, length as u64, true) {
            return EFAULT;
        }
        let Some(file) = self.file(descriptor).filter(|f| f.dir) else { return EBADF };
        let mut out: Vec<u8> = Vec::new();
        let mut at = file.at();
        while at + 11 <= file.data.len() {
            let name_length = u16::from_le_bytes([file.data[at + 9], file.data[at + 10]]) as usize;
            // `lseek` may have left the position in the middle of an entry
            let Some(name) = file.data.get(at + 11..at + 11 + name_length) else { return EINVAL };
            let record = (19 + name_length + 1).div_ceil(8) * 8;
            if out.len() + record > length {
                if out.is_empty() {
                    return EINVAL;
                }
                break;
            }
            let start = out.len();
            out.resize(start + record, 0);
            out[start..start + 8].copy_from_slice(&(at as u64 + 2).to_le_bytes()); // inode: any number
            out[start + 8..start + 16].copy_from_slice(&((at + 11 + name_length) as u64).to_le_bytes());
            out[start + 16..start + 18].copy_from_slice(&(record as u16).to_le_bytes());
            out[start + 18] = match file.data[at] {
                b'd' => 4,
                b'l' => 10,
                _ => 8,
            };
            out[start + 19..start + 19 + name_length].copy_from_slice(name);
            at += 11 + name_length;
        }
        file.set_at(at);
        unsafe { core::ptr::copy_nonoverlapping(out.as_ptr(), address as *mut u8, out.len()) }
        out.len() as i64
    }

    /// stat, lstat and newfstatat with a path.
    /// `follow`: stat, not lstat: a symbolic link shows what it points to.
    pub(super) fn stat_path(&mut self, path: u64, address: u64, follow: bool) -> i64 {
        match self.path(path).ok_or(EFAULT).and_then(|p| self.path_info_of(p, follow)) {
            Ok(info) => self.fill_stat(address, info),
            Err(e) => e,
        }
    }

    /// (mode, size, inode) of the file at an already read path.
    pub(super) fn path_info_of(&mut self, path: String, follow: bool) -> Result<(u32, u64, u64), i64> {
        if evdev::is_device(&path) {
            return Ok((0o020640, 0, inode_of(&path))); // an event device
        }
        let mut found = self.lookup(&path);
        if follow && matches!(found, Ok((b'l', _))) {
            // a folder if it can be listed, else a file of the size it has when read
            found = if self.list(&path).is_ok() {
                Ok((b'd', 0))
            } else {
                match self.ask(Request::Load(path.clone())) {
                    Ok(data) => Ok((b'f', data.len() as u64)),
                    Err("not found") => Err(ENOENT),
                    Err(_) => Err(EIO),
                }
            };
        }
        let inode = inode_of(&path);
        found.map(|(kind, size)| {
            (
                if kind == b'd' {
                    0o040755
                } else if kind == b'l' {
                    0o120777
                } else {
                    0o100755
                },
                size,
                inode,
            )
        })
    }

    pub(super) fn file(&mut self, descriptor: u64) -> Option<&mut OpenFile> {
        if descriptor < 3 {
            return self.stdio.get_mut(descriptor as usize)?.as_mut();
        }
        self.files.get_mut(usize::try_from(descriptor.checked_sub(3)?).ok()?)?.as_mut()
    }

    /// An error answer from the file server as a system call result.
    pub(super) fn errno(error: &str) -> i64 {
        match error {
            "not found" => ENOENT,
            "file exists" | "already exists" => EEXIST,
            "cannot move between volumes" => -18, // EXDEV: `mv` programs copy then
            "read-only filesystem" => -30,
            crate::files::winscope::REFUSED_SCOPE => -13, // EACCES
            e if e.contains("not empty") => -39,
            _ => EIO,
        }
    }

    /// unlink, rmdir, mkdir: one request with a path.
    pub(super) fn change(&mut self, path: u64, make: fn(String) -> Request) -> i64 {
        let Some(path) = self.path(path) else { return EFAULT };
        match self.ask(make(path)) {
            Ok(_) => 0,
            Err(e) => Self::errno(e),
        }
    }

    pub(super) fn rename(&mut self, from: u64, to: u64) -> i64 {
        let (Some(from), Some(to)) = (self.path(from), self.path(to)) else { return EFAULT };
        match self.ask(Request::Rename(from, to)) {
            Ok(_) => 0,
            Err(e) => Self::errno(e),
        }
    }

    /// 0 if the path exists, else the error.
    pub(super) fn exists(&mut self, path: u64) -> i64 {
        match self.path(path).map(|p| self.lookup(&p)) {
            Some(Ok(_)) => 0,
            Some(Err(e)) => e,
            None => EFAULT,
        }
    }

    /// ftruncate and fsync: the data of a file open for writing.
    pub(super) fn truncate(&mut self, descriptor: u64, length: u64) -> i64 {
        let Some(file) = self.file(descriptor).filter(|f| f.writing) else { return EBADF };
        if file.ranged.is_some() {
            let path = file.path.clone();
            if self.ask(Request::SetLen(path, length)).is_err() {
                return EIO;
            }
            if let Some(file) = self.file(descriptor) {
                if let Some(size) = &file.ranged {
                    size.store(length, Ordering::Release);
                }
            }
            return 0;
        }
        if length > FILE_LIMIT as u64 {
            // grown past what is held in memory: stored, from here on the volume keeps it
            let (path, contents) = (file.path.clone(), core::mem::take(&mut file.data));
            let size = contents.len() as u64;
            if self.ask(Request::Store(path.clone(), contents)).is_err() {
                return EIO;
            }
            if let Some(file) = self.file(descriptor) {
                file.set_ranged(size);
            }
            if self.ask(Request::SetLen(path, length)).is_err() {
                return EIO;
            }
            if let Some(file) = self.file(descriptor) {
                if let Some(size) = &file.ranged {
                    size.store(length, Ordering::Release);
                }
            }
            return 0;
        }
        file.data.resize(length as usize, 0);
        0
    }

    pub(super) fn sync_file(&mut self, descriptor: u64) -> i64 {
        let Some(file) = self.file(descriptor) else { return EBADF };
        if !file.writing {
            return 0;
        }
        let (path, data) = (file.path.clone(), file.data.clone());
        match self.ask(Request::Store(path, data)) {
            Ok(_) => 0,
            Err(_) => EIO,
        }
    }

    /// pread64: reads at an offset, the position stays.
    pub(super) fn pread(&mut self, descriptor: u64, address: u64, length: u64, offset: u64) -> i64 {
        let Some(file) = self.file(descriptor).filter(|f| !f.dir && f.pipe.is_none() && !f.writing) else {
            return EBADF;
        };
        if offset > i64::MAX as u64 {
            return EINVAL;
        }
        if file.ranged.is_some() {
            // a file on the volume: read from there, never more than one read of the usual size
            let (path, size) = (file.path.clone(), file.len());
            let n = length.min(size.saturating_sub(offset)).min(FILE_LIMIT as u64) as usize;
            if n == 0 {
                return 0;
            }
            if !self.accessible(address, n as u64, true) {
                return EFAULT;
            }
            return match self.ask(Request::ReadAt(path, offset, n)) {
                Ok(bytes) if bytes.len() <= n => {
                    // SAFETY: the range was checked to be mapped and writable; `bytes` is at most `n` long.
                    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), address as *mut u8, bytes.len()) }
                    bytes.len() as i64
                }
                _ => EIO,
            };
        }
        let from = (offset as usize).min(file.data.len());
        let n = (length as usize).min(file.data.len() - from);
        if !self.accessible(address, n as u64, true) {
            return EFAULT;
        }
        let Some(file) = self.file(descriptor) else { return EBADF };
        unsafe { core::ptr::copy_nonoverlapping(file.data[from..from + n].as_ptr(), address as *mut u8, n) }
        n as i64
    }

    /// lseek. Seeking past the end of a written file fills it with zeros on the
    /// next write.
    pub(super) fn seek(&mut self, descriptor: u64, offset: u64, whence: u64) -> i64 {
        let Some(file) = self.file(descriptor) else { return EBADF };
        let base = match whence {
            0 => 0,
            1 => file.at(),
            2 => file.len() as usize,
            _ => return EINVAL,
        };
        let limit = if file.ranged.is_some() { i64::MAX } else { FILE_LIMIT as i64 };
        match (base as i64).checked_add(offset as i64) {
            Some(at) if (0..=limit).contains(&at) => {
                file.set_at(at as usize);
                at
            }
            _ => EINVAL,
        }
    }

    /// `struct stat` for a descriptor: type, size and block size.
    pub(super) fn fstat(&mut self, descriptor: u64, address: u64) -> i64 {
        match self.fd_info(descriptor) {
            Ok(info) => self.fill_stat(address, info),
            Err(e) => e,
        }
    }

    /// (mode, size, inode) of an open descriptor.
    pub(super) fn fd_info(&mut self, descriptor: u64) -> Result<(u32, u64, u64), i64> {
        let inode = self.file(descriptor).map_or(descriptor + 1, |f| inode_of(&f.path));
        Ok(if descriptor <= 2 && self.stdio[descriptor as usize].is_none() {
            (0o020620u32, 0u64, inode) // a terminal
        } else if self.device(descriptor).is_some() {
            (0o020640, 0, inode) // an event device
        } else if self.file(descriptor).is_some_and(|f| f.pipe.is_some()) {
            (0o010600, 0, inode) // a pipe
        } else if let Some(file) = self.file(descriptor) {
            if file.dir { (0o040755, 0, inode) } else { (0o100755, file.len(), inode) }
        } else {
            return Err(EBADF);
        })
    }

    fn fill_stat(&mut self, address: u64, (mode, size, inode): (u32, u64, u64)) -> i64 {
        if !self.accessible(address, 144, true) {
            return EFAULT;
        }
        let mut stat = [0u8; 144];
        stat[8..16].copy_from_slice(&inode.to_le_bytes());
        stat[16..24].copy_from_slice(&1u64.to_le_bytes()); // one link
        stat[24..28].copy_from_slice(&mode.to_le_bytes());
        stat[48..56].copy_from_slice(&size.to_le_bytes());
        stat[56..64].copy_from_slice(&4096u64.to_le_bytes());
        stat[64..72].copy_from_slice(&size.div_ceil(512).to_le_bytes());
        unsafe { core::ptr::copy_nonoverlapping(stat.as_ptr(), address as *mut u8, 144) }
        0
    }

    pub(super) fn close(&mut self, descriptor: u64) -> i64 {
        if descriptor < 3 {
            self.stdio[descriptor as usize] = None;
            return 0;
        }
        let slot = descriptor.checked_sub(3).and_then(|i| self.files.get_mut(i as usize));
        let Some(file) = slot.and_then(Option::take) else { return EBADF };
        if file.writing && file.ranged.is_none() && self.ask(Request::Store(file.path, file.data)).is_err() {
            return EIO;
        }
        0
    }
}
