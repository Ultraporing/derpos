//! The current directory (chdir, fchdir, getcwd), openat and statx with a directory descriptor.

use super::*;

const AT_FDCWD: i32 = -100;
const AT_EMPTY_PATH: u64 = 0x1000;
const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
/// AT_NO_AUTOMOUNT and the two AT_STATX_* sync flags: accepted, they mean nothing here.
const STATX_IGNORED: u64 = 0x800 | 0x6000;
/// STATX_TYPE, MODE, NLINK, SIZE, BLOCKS: what is filled in.
const STATX_FILLED: u32 = 0x1 | 0x2 | 0x4 | 0x200 | 0x400;
const ERANGE: i64 = -34;
const ENOTDIR: i64 = -20;

/// `path` with "." and ".." resolved, absolute. ".." at the top stays at the top.
fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name),
        }
    }
    let mut out = String::new();
    for part in parts {
        out.push('/');
        out.push_str(part);
    }
    if out.is_empty() { String::from("/") } else { out }
}

impl Process {
    /// A relative path read from user memory is relative to the current directory once the program has set one.
    pub(super) fn in_cwd(&self, path: String) -> String {
        if self.cwd.is_empty() || path.is_empty() || path.starts_with('/') {
            path
        } else {
            normalize(&[self.cwd.as_str(), "/", path.as_str()].concat())
        }
    }

    /// The path at `address`, read relative to the directory descriptor `dirfd` (or the current directory).
    fn path_at(&mut self, dirfd: u64, address: u64) -> Result<String, i64> {
        let Some(text) = self.path_text(address) else { return Err(EFAULT) };
        if dirfd as i32 == AT_FDCWD || text.starts_with('/') {
            return Ok(self.in_cwd(text));
        }
        let Some(directory) = self.file(dirfd) else { return Err(EBADF) };
        if !directory.dir {
            return Err(ENOTDIR);
        }
        Ok(normalize(&[directory.path.as_str(), "/", text.as_str()].concat()))
    }

    /// The path text as the program wrote it.
    pub(super) fn path_text(&mut self, address: u64) -> Option<String> {
        let cwd = core::mem::take(&mut self.cwd);
        let text = self.path(address);
        self.cwd = cwd;
        text
    }

    /// openat with a directory descriptor (AT_FDCWD is `open`).
    pub(super) fn open_at(&mut self, dirfd: u64, path: u64, flags: u64) -> i64 {
        match self.path_at(dirfd, path) {
            Ok(path) => self.open_named(path, flags),
            Err(e) => e,
        }
    }

    pub(super) fn chdir(&mut self, path: u64) -> i64 {
        let Some(path) = self.path(path) else { return EFAULT };
        self.enter(path)
    }

    pub(super) fn fchdir(&mut self, descriptor: u64) -> i64 {
        match self.file(descriptor) {
            Some(f) if f.dir => {
                let path = f.path.clone();
                self.enter(path)
            }
            Some(_) => ENOTDIR,
            None => EBADF,
        }
    }

    /// Makes `path` the current directory if it is one.
    fn enter(&mut self, path: String) -> i64 {
        // through a link of /sys into what it names, as Linux: ".." and `getcwd` go by that folder
        let path = match sysfs::resolve(&path, true) {
            Some((real, sysfs::Node::Folder(_))) => real,
            _ => normalize(&path),
        };
        if path != "/" {
            match self.lookup(&path) {
                Ok((b'd', _)) => {}
                Ok(_) => return ENOTDIR,
                Err(e) => return e,
            }
        }
        self.cwd = if path == "/" { String::new() } else { path };
        0
    }

    /// getcwd: the path and its NUL; the length with the NUL, or ERANGE.
    pub(super) fn getcwd(&mut self, address: u64, size: u64) -> i64 {
        let mut bytes = if self.cwd.is_empty() { String::from("/") } else { self.cwd.clone() }.into_bytes();
        bytes.push(0);
        if size < bytes.len() as u64 {
            return ERANGE;
        }
        let length = bytes.len() as i64;
        if self.put(address, &bytes) != 0 { EFAULT } else { length }
    }

    /// (mode, size) of the file at `path` as `statx` and `fstatat64` look it up (AT_EMPTY_PATH, AT_SYMLINK_NOFOLLOW).
    pub(super) fn info_at(&mut self, dirfd: u64, path: u64, flags: u64) -> Result<(u32, u64, u64), i64> {
        let Some(text) = self.path_text(path) else { return Err(EFAULT) };
        if !text.is_empty() {
            let resolved = self.path_at(dirfd, path)?;
            return self.path_info_of(resolved, flags & AT_SYMLINK_NOFOLLOW == 0);
        }
        if flags & AT_EMPTY_PATH == 0 {
            return Err(ENOENT);
        }
        if dirfd as i32 == AT_FDCWD {
            let here = if self.cwd.is_empty() { String::from("/") } else { self.cwd.clone() };
            return self.path_info_of(here, true);
        }
        self.fd_info(dirfd)
    }

    /// statx: the same facts as `stat`, in the larger layout. Times, owner and inode are not kept.
    pub(super) fn statx(&mut self, dirfd: u64, path: u64, flags: u64, buffer: u64) -> i64 {
        if flags & !(AT_EMPTY_PATH | AT_SYMLINK_NOFOLLOW | STATX_IGNORED) != 0 {
            return EINVAL;
        }
        let info = self.info_at(dirfd, path, flags);
        let (mode, size, inode) = match info {
            Ok(v) => v,
            Err(e) => return e,
        };
        let mut out = [0u8; 256];
        out[..4].copy_from_slice(&STATX_FILLED.to_le_bytes());
        out[4..8].copy_from_slice(&4096u32.to_le_bytes());
        out[16..20].copy_from_slice(&1u32.to_le_bytes());
        out[28..30].copy_from_slice(&(mode as u16).to_le_bytes());
        out[32..40].copy_from_slice(&inode.to_le_bytes());
        out[40..48].copy_from_slice(&size.to_le_bytes());
        out[48..56].copy_from_slice(&size.div_ceil(512).to_le_bytes());
        let device = super::dri::device_number(inode);
        out[128..132].copy_from_slice(&((device >> 8) as u32).to_le_bytes());
        out[132..136].copy_from_slice(&((device & 0xFF) as u32).to_le_bytes());
        self.put(buffer, &out)
    }
}

/// The inode number of a file, made from its path (FNV-1a, never 0): a dynamic linker takes two files with the same
/// number for the same library.
pub(super) fn inode_of(path: &str) -> u64 {
    path.bytes().fold(0xCBF2_9CE4_8422_2325, |hash, byte| (hash ^ byte as u64).wrapping_mul(0x100_0000_01B3)) | 1
}

impl Process {
    /// newfstatat: the path relative to a directory descriptor.
    pub(super) fn stat_at(&mut self, dirfd: u64, path: u64, address: u64, flags: u64) -> i64 {
        match self.info_at(dirfd, path, flags) {
            Ok(info) => self.fill_stat(address, info),
            Err(e) => e,
        }
    }

    /// access and faccessat: there are no access rights here, what exists may be used. Writing to a read-only volume
    /// says so: a program (apt) then keeps in memory what it would have written.
    pub(super) fn access_at(&mut self, dirfd: u64, path: u64, mode: u64) -> i64 {
        const W_OK: u64 = 2;
        match self.path_at(dirfd, path) {
            Ok(p) if super::evdev::is_device(&p) || super::devfs::is_device(&p) => 0,
            Ok(p) => match self.lookup(&p) {
                Err(e) => e,
                Ok(_) if mode & W_OK != 0 && self.read_only(p) => EROFS,
                Ok(_) => 0,
            },
            Err(e) => e,
        }
    }

    fn read_only(&mut self, path: String) -> bool {
        let below = |folder| path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
        if ["/proc", "/dev"].into_iter().any(below) {
            return false;
        }
        self.ask(Request::Space(path)).is_ok_and(|raw| raw.get(32) == Some(&1))
    }

    /// unlinkat and mkdirat: one request with the path relative to a directory descriptor.
    pub(super) fn change_at(&mut self, dirfd: u64, path: u64, make: fn(String) -> Request) -> i64 {
        match self.path_at(dirfd, path) {
            Ok(path) => self.send_change(path, make),
            Err(e) => e,
        }
    }
}

impl Process {
    /// Sends one change of a path. A file that was removed stays usable through the descriptors that are open on it,
    /// and is not stored again when they are closed.
    pub(super) fn send_change(&mut self, path: String, make: fn(String) -> Request) -> i64 {
        let request = make(path.clone());
        let removes = matches!(request, Request::Remove(_));
        if removes && (self.shared.unix.remove(&path) || self.shared.shm.remove(&path)) {
            return 0; // a named socket or shared memory file is only in memory
        }
        if let Err(e) = self.ask(request) {
            return Self::errno(e);
        }
        if removes {
            self.files.iter_mut().flatten().filter(|f| f.path == path).for_each(|f| f.path.clear());
        }
        0
    }
}

impl Process {
    /// Before a descriptor is copied (dup, fork): a file that is written is from here on written straight to the
    /// volume, so that all copies write the same file (`cmd >file` of a shell writes through such a copy).
    pub(super) fn write_through(&mut self, descriptor: u64) -> i64 {
        if self.confined() {
            return 0;
        }
        let Some(file) = self.file(descriptor) else { return 0 };
        if !file.writing || file.ranged.is_some() || file.path.is_empty() {
            return 0;
        }
        // a copy: if storing fails, the descriptor keeps the data, and `close` does not cut the file short
        let (path, contents) = (file.path.clone(), file.data.to_vec());
        let size = contents.len() as u64;
        if let Err(e) = self.ask(Request::Store(path, contents)) {
            return Self::errno(e);
        }
        if let Some(file) = self.file(descriptor) {
            file.set_ranged(size);
        }
        0
    }
}

impl Process {
    /// Sets whether `execve` closes a descriptor (O_CLOEXEC, F_SETFD); gives the descriptor (or error) back.
    pub(super) fn close_on_exec(&mut self, descriptor: i64, closes: bool) -> i64 {
        if descriptor >= 3 && self.file(descriptor as u64).is_some() {
            if closes {
                self.cloexec.insert(descriptor as u64);
            } else {
                self.cloexec.remove(&(descriptor as u64));
            }
        }
        descriptor
    }

    /// F_GETFD.
    pub(super) fn closes_on_exec(&mut self, descriptor: u64) -> i64 {
        self.cloexec.contains(&descriptor) as i64
    }
}
