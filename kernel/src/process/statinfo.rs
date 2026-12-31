//! `stat` and its relatives: the type, size and inode number of paths and descriptors.

use super::fileops::inode_of;
use super::*;

impl Process {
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
        if let Some(info) = dri::info(&path) {
            return Ok(info);
        }
        if devfs::is_device(&path) {
            return Ok((0o020666, 0, inode_of(&path)));
        }
        // stat follows a link of the virtual /sys to what it names
        if follow && let Some(node) = sysfs::lookup(&path, true) {
            let (mode, size) = match node {
                sysfs::Node::Folder(_) => (0o040755, 0),
                sysfs::Node::File(data) => {
                    (if syspower::writable(&path) { 0o100644 } else { 0o100444 }, data.len() as u64)
                }
                sysfs::Node::Link(_) => return Err(ENOENT),
            };
            return Ok((mode, size, inode_of(&path)));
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
                } else if kind == b's' {
                    0o140777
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
        if let Some(file) = self.dri_of(descriptor) {
            return Ok(self.dri_stat(&file));
        }
        if let Some(file) = self.memfd_of(descriptor) {
            // its own inode: programs compare them
            return Ok((0o100777, file.size(), file.inode));
        }
        Ok(if descriptor <= 2 && self.stdio[descriptor as usize].is_none() {
            (0o020620u32, 0u64, inode) // a terminal
        } else if self.file(descriptor).is_some_and(|f| devfs::is_device(&f.path)) {
            (
                if self.file(descriptor).is_some_and(|f| devfs::is_terminal(&f.path)) { 0o020620 } else { 0o020666 },
                0,
                inode,
            )
        } else if self.device(descriptor).is_some() {
            (0o020640, 0, inode) // an event device
        } else if self.is_socket(descriptor) {
            (0o140777, 0, inode) // a socket
        } else if self.file(descriptor).is_some_and(|f| f.pipe.is_some()) {
            (0o010600, 0, inode) // a pipe
        } else if let Some(file) = self.file(descriptor) {
            if file.dir { (0o040755, 0, inode) } else { (0o100755, file.len(), inode) }
        } else {
            return Err(EBADF);
        })
    }

    pub(super) fn fill_stat(&mut self, address: u64, (mode, size, inode): (u32, u64, u64)) -> i64 {
        if !self.accessible(address, 144, true) {
            return EFAULT;
        }
        let mut stat = [0u8; 144];
        stat[8..16].copy_from_slice(&inode.to_le_bytes());
        stat[16..24].copy_from_slice(&1u64.to_le_bytes()); // one link
        stat[24..28].copy_from_slice(&mode.to_le_bytes());
        stat[40..48].copy_from_slice(&dri::device_number(inode).to_le_bytes());
        stat[48..56].copy_from_slice(&size.to_le_bytes());
        stat[56..64].copy_from_slice(&4096u64.to_le_bytes());
        stat[64..72].copy_from_slice(&size.div_ceil(512).to_le_bytes());
        usercopy::write_slice(address, &stat[..144]);
        0
    }
}
