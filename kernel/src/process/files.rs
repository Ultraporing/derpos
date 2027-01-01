//! Opening, stat, seek and close, and the file server requests.

use super::binsh;
use super::dri::EBUSY;
use super::*;

impl Process {
    /// Whether the program is held to its own folders where it writes (a Windows program of any kind).
    pub(super) fn confined(&self) -> bool {
        self.windows || self.win16.is_some()
    }

    /// Hands a request to the thread in `run` and waits for the answer.
    pub(super) fn ask(&mut self, request: Request) -> Response {
        self.ask_as(request, true)
    }

    /// `ask`, where `stand_in` false means the volume alone: what is about to be written or created.
    fn ask_as(&mut self, request: Request, stand_in: bool) -> Response {
        // a Windows program is held to its folders (files/winscope.rs), and reads through the write overlay of its
        // installation (files/overlay.rs): both need to know which program asks
        let changed = request.changes().first().map(|p| String::from(*p)).filter(|_| self.confined());
        let reads = self.confined()
            && matches!(
                request,
                Request::Load(_)
                    | Request::Exec(_)
                    | Request::List(_)
                    | Request::Stat(_)
                    | Request::ReadAt(..)
                    | Request::InOverlay(_)
            );
        // DerpOS's own /bin/sh stands in where there is none (binsh.rs)
        let stands = (stand_in && !self.confined()).then(|| binsh::stands(&request)).flatten();
        let asked = stands.map(|what| (what, binsh::part(&request)));
        let request = match changed.is_some() || reads {
            true => Request::Guarded(self.own_program(), Box::new(request)),
            false => request,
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
        let response = match asked {
            Some((what, part)) => binsh::answer(what, part, response),
            None => response,
        };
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
        if path.starts_with(shm::FOLDER) && flags & 0o200000 == 0 {
            return self.open_shm(&path, flags);
        }
        let free = self.files.iter().position(Option::is_none).unwrap_or(self.files.len());
        if free >= crate::limits::open_files() {
            return EMFILE;
        }
        if flags & 0o200000 == 0
            && let Some(result) = self.open_memory(&path, flags, free)
        {
            return result;
        }
        if flags & 0o200000 != 0 {
            // O_DIRECTORY: the listing, with . and .. first
            if flags & 3 != 0 {
                return EINVAL;
            }
            // a descriptor of a /sys folder keeps the path behind the links, for `openat` with ".."
            let path = match sysfs::resolve(&path, true) {
                Some((real, sysfs::Node::Folder(_))) => real,
                _ => path,
            };
            let listing = self.proc_folder(&path).or_else(|| evdev::listing(&path)).or_else(|| devfs::listing(&path));
            let listing = listing.or_else(|| dri::listing(&path));
            let Ok(mut listing) = listing.map_or_else(|| self.list(&path), Ok) else { return ENOENT };
            // a folder of the virtual /sys also shows what the volume has there
            if sysfs::lookup(&path, true).is_some() {
                for entry in self.list(&path).unwrap_or_default() {
                    if !listing.iter().any(|e| e.0 == entry.0) {
                        listing.push(entry);
                    }
                }
            }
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
                data: Arc::new(data),
                at: Arc::default(),
                writing: false,
                dir: true,
                ranged: None,
                special: None,
            });
            return self.add_file(file, free);
        }
        if flags & 3 == 0
            && let Some(data) = self.mounts_file(&path)
        {
            let file = OpenFile {
                pipe: None,
                device: None,
                path,
                data: Arc::new(data),
                at: Arc::default(),
                writing: false,
                dir: false,
                ranged: None,
                special: None,
            };
            return self.add_file(Some(file), free);
        }
        if let Some(result) = self.open_pseudo(&path, free) {
            return result;
        }
        if let Some(result) = self.open_device(&path, flags, free) {
            return result;
        }
        if let Some(result) = self.open_dri(&path, flags, free) {
            return result;
        }
        if flags & 3 != 0 && syspower::writable(&path) {
            return self.open_setting(path, free);
        }
        // reading, or writing a whole file (O_WRONLY, with O_CREAT, O_EXCL, O_TRUNC, O_APPEND)
        let writing = match flags & 3 {
            0 => false,
            1 | 2 => true,
            _ => return EINVAL,
        };
        // DerpOS's /bin/sh is only there to be read and run: a write or an exclusive creation meets the volume
        let stand_in = !writing && flags & 0xC0 != 0xC0;
        // a write that would only fail when the file is stored is refused now
        if writing && self.confined() {
            match self.ask(Request::MayWrite(path.clone())) {
                Ok(_) => {}
                Err(error) => return Self::errno(error),
            }
        }
        // a new file of a Linux program exists from the open on (it may remove it at once and go on using it)
        let mut created = false;
        if writing
            && flags & 0x40 != 0
            && !self.confined()
            && self.ask_as(Request::Stat(path.clone()), stand_in) == Err("not found")
        {
            if let Err(e) = self.ask(Request::Store(path.clone(), Vec::new())) {
                return Self::errno(e);
            }
            created = true;
        }
        // a file bigger than FILE_LIMIT that is not cut to zero stays on the volume
        if flags & 0x200 == 0 && self.proc_file(&path).is_none() {
            if let Ok(size) = self
                .ask_as(Request::Stat(path.clone()), stand_in)
                .map(|b| u64::from_le_bytes(b.try_into().unwrap_or([0; 8])))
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
                            data: Arc::default(),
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
            let existing = if created || flags & 0x200 != 0 && flags & 0x80 == 0 {
                Some(Vec::new())
            } else {
                self.ask_as(Request::Load(path.clone()), stand_in).ok()
            };
            match existing {
                Some(_) if !created && flags & 0xC0 == 0xC0 => return EEXIST,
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
        } else if let Some(data) = self.proc_file(&path) {
            data
        } else {
            match self.ask(Request::Load(path.clone())) {
                Ok(data) if data.len() <= FILE_LIMIT => data,
                Ok(_) => return EFBIG,
                Err("not found") => return ENOENT,
                // a directory may be opened for reading without O_DIRECTORY
                Err(_) if matches!(self.lookup(&path), Ok((b'd', _))) => {
                    return self.open_named(path, flags | 0o200000);
                }
                Err(_) => return EIO,
            }
        };
        let at = if writing && flags & 0x400 != 0 { data.len() } else { 0 };
        self.add_file(
            Some(OpenFile {
                pipe: None,
                device: None,
                path,
                data: Arc::new(data),
                at: Arc::new(AtomicUsize::new(at)),
                writing,
                dir: false,
                ranged: None,
                special: None,
            }),
            free,
        )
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
        if wayland::folder(path) {
            return Ok((b'd', 0));
        }
        if let Some(sysfs::Node::Link(_)) = sysfs::lookup(path, false) {
            return Ok((b'l', 0));
        }
        if self.proc_folder(path).is_some() {
            return Ok((b'd', 0));
        }
        if let Some(data) = self.proc_file(path) {
            return Ok((b'f', data.len() as u64));
        }
        if self.shared.unix.has(path) {
            return Ok((b's', 0));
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
        // a volume without a /bin still has the folder of DerpOS's /bin/sh
        if !self.confined() && binsh::folder(path) && !entries.iter().any(|e| e.0.eq_ignore_ascii_case(name)) {
            return Ok((b'd', 0));
        }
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
        usercopy::write_slice(address, &out);
        out.len() as i64
    }

    /// A number a call into a driver holds for a file that is not there yet (dri_calls.rs): no file to any call,
    /// and not to be closed or replaced.
    pub(super) fn reserved_descriptor(&self, descriptor: u64) -> bool {
        let slot = descriptor.checked_sub(3).and_then(|i| self.files.get(usize::try_from(i).ok()?)?.as_ref());
        slot.is_some_and(OpenFile::is_reserved)
    }

    pub(super) fn file(&mut self, descriptor: u64) -> Option<&mut OpenFile> {
        if self.no_standard(descriptor) || self.reserved_descriptor(descriptor) {
            return None;
        }
        let file = if descriptor < 3 {
            self.stdio.get_mut(descriptor as usize)?.as_mut()?
        } else {
            self.files.get_mut(usize::try_from(descriptor.checked_sub(3)?).ok()?)?.as_mut()?
        };
        file.join_stream();
        Some(file)
    }

    /// An error answer from the file server as a system call result.
    pub(super) fn errno(error: &str) -> i64 {
        match error {
            "not found" => ENOENT,
            "file exists" | "already exists" | "that name is taken" | "the target exists" => EEXIST,
            "cannot move between volumes" => -18, // EXDEV: `mv` programs copy then
            "read-only filesystem" => -30,
            "no space left" | "disk full" | "no free inodes" => -28,
            // a btrfs volume whose data or metadata chunks are full
            e if e.contains("no free data space") || e.contains("no free metadata space") => -28,
            e if e.contains("metadata space is nearly full") => -28,
            crate::files::winscope::REFUSED_SCOPE => -13, // EACCES
            e if e.contains("not empty") => -39,
            _ => EIO,
        }
    }

    /// unlink, rmdir, mkdir: one request with a path.
    pub(super) fn change(&mut self, path: u64, make: fn(String) -> Request) -> i64 {
        let Some(path) = self.path(path) else { return EFAULT };
        self.send_change(path, make)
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
        if let Some(file) = self.memfd_of(descriptor) {
            let limit = self.memfd_limit();
            return file.set_size(length, limit);
        }
        let Some(file) = self.file(descriptor).filter(|f| f.writing) else { return EBADF };
        if file.ranged.is_some() {
            let path = file.path.clone();
            if let Err(e) = self.ask(Request::SetLen(path, length)) {
                return Self::errno(e);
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
            let (path, contents) = (file.path.clone(), Arc::unwrap_or_clone(core::mem::take(&mut file.data)));
            let size = contents.len() as u64;
            if let Err(e) = self.ask(Request::Store(path.clone(), contents)) {
                return Self::errno(e);
            }
            if let Some(file) = self.file(descriptor) {
                file.set_ranged(size);
            }
            if let Err(e) = self.ask(Request::SetLen(path, length)) {
                return Self::errno(e);
            }
            if let Some(file) = self.file(descriptor) {
                if let Some(size) = &file.ranged {
                    size.store(length, Ordering::Release);
                }
            }
            return 0;
        }
        self.buffer(descriptor, length as usize).map_or_else(|error| error, |_| 0)
    }

    pub(super) fn sync_file(&mut self, descriptor: u64) -> i64 {
        let Some(file) = self.file(descriptor) else { return EBADF };
        if !file.writing {
            return 0;
        }
        let (path, data) = (file.path.clone(), file.data.to_vec());
        match self.ask(Request::Store(path, data)) {
            Ok(_) => 0,
            Err(e) => Self::errno(e),
        }
    }

    /// pread64: reads at an offset, the position stays.
    pub(super) fn pread(&mut self, descriptor: u64, address: u64, length: u64, offset: u64) -> i64 {
        if let Some(fds::Special::Mem(mem)) = self.special_of(descriptor) {
            return self.mem_io(&mem, address, length, Some(offset), false);
        }
        if let Some(file) = self.memfd_of(descriptor) {
            return if offset > i64::MAX as u64 { EINVAL } else { self.memfd_read(&file, address, length, offset) };
        }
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
                    usercopy::write_slice(address, &bytes);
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
        usercopy::write_slice(address, &file.data[from..from + n]);
        n as i64
    }

    /// lseek. Seeking past the end of a written file fills it with zeros on the
    /// next write.
    pub(super) fn seek(&mut self, descriptor: u64, offset: u64, whence: u64) -> i64 {
        if let Some(file) = self.dri_of(descriptor) {
            return self.dri_seek(&file, offset, whence);
        }
        if let Some(fds::Special::Mem(mem)) = self.special_of(descriptor) {
            return mem.seek(offset, whence);
        }
        let size = self.memfd_of(descriptor).map(|f| f.size());
        let Some(file) = self.file(descriptor) else { return EBADF };
        let base = match whence {
            0 => 0,
            1 => file.at(),
            2 => size.unwrap_or_else(|| file.len()) as usize,
            _ => return EINVAL,
        };
        let limit = if file.ranged.is_some() || size.is_some() { i64::MAX } else { FILE_LIMIT as i64 };
        match (base as i64).checked_add(offset as i64) {
            Some(at) if (0..=limit).contains(&at) => {
                file.set_at(at as usize);
                at
            }
            _ => EINVAL,
        }
    }

    pub(super) fn close(&mut self, descriptor: u64) -> i64 {
        if descriptor < 3 {
            if self.no_standard(descriptor) {
                return EBADF; // closing nothing must not give the terminal back
            }
            self.stdio[descriptor as usize] = None;
            return 0;
        }
        if self.reserved_descriptor(descriptor) {
            return EBUSY;
        }
        let slot = descriptor.checked_sub(3).and_then(|i| self.files.get_mut(i as usize));
        let Some(file) = slot.and_then(Option::take) else { return EBADF };
        if file.writing
            && !file.path.is_empty()
            && file.ranged.is_none()
            && let Err(e) = self.ask(Request::Store(file.path, Arc::unwrap_or_clone(file.data)))
        {
            return Self::errno(e);
        }
        0
    }
}
