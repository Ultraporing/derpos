//! statfs and fstatfs, and the mount list of `/proc`.

use super::*;
use crate::files::space::VolumeSpace;

/// Magic numbers of `struct statfs`.
const MAGIC: [(&str, u64); 7] = [
    ("ext4", 0xEF53),
    ("FAT32", 0x4d44),
    ("exFAT", 0x2011_BAB0),
    ("XFS", 0x5846_5342),
    ("btrfs", 0x9123_683E),
    ("NTFS", 0x5346_544e),
    ("tmpfs", 0x0102_1994),
];

/// The answer to `Request::Space`: block size, blocks, free blocks, magic, read only.
pub fn encode_space(volume: &VolumeSpace) -> Vec<u8> {
    let magic = MAGIC.iter().find(|m| m.0 == volume.kind).map_or(0, |m| m.1);
    let space = volume.space.map_or([4096, 0, 0], |s| [s.block, s.total, s.free]);
    [space[0], space[1], space[2], magic, !volume.writable as u64].map(u64::to_le_bytes).concat()
}

/// Is `path` the mount list? Some(true) for mountinfo.
pub(super) fn mount_list(path: &str) -> Option<bool> {
    match path {
        "/proc/mounts" | "/proc/self/mounts" | "/etc/mtab" => Some(false),
        "/proc/self/mountinfo" => Some(true),
        _ => None,
    }
}

impl Process {
    /// What a program that opens the mount list reads, if the run has mounts of its own.
    pub(super) fn mounts_file(&mut self, path: &str) -> Option<Vec<u8>> {
        let info = mount_list(path)?;
        self.ask(Request::Mounts(info)).ok()
    }

    pub(super) fn statfs(&mut self, path: u64, address: u64) -> i64 {
        let Some(path) = self.path(path) else { return EFAULT };
        match self.lookup(&path) {
            Ok(_) => self.statfs_of(path, address),
            Err(e) => e,
        }
    }

    pub(super) fn fstatfs(&mut self, descriptor: u64, address: u64) -> i64 {
        let path = match self.file(descriptor) {
            Some(file) => file.path.clone(),
            None if descriptor < 3 => String::new(),
            None => return EBADF,
        };
        self.statfs_of(if path.starts_with('/') { path } else { String::from("/") }, address)
    }

    fn statfs_of(&mut self, path: String, address: u64) -> i64 {
        // the pseudo file systems have no size
        let pseudo = [("/proc", 0x9FA0), ("/dev", 0x0102_1994)]
            .into_iter()
            .find(|p| path.strip_prefix(p.0).is_some_and(|r| r.is_empty() || r.starts_with('/')));
        let [block, total, free, magic, read_only] = match pseudo {
            Some((_, magic)) => [4096, 0, 0, magic, 0],
            None => match self.ask(Request::Space(path)) {
                Ok(raw) if raw.len() == 40 => {
                    core::array::from_fn(|i| u64::from_le_bytes(raw[i * 8..i * 8 + 8].try_into().unwrap()))
                }
                Ok(_) => return EIO,
                Err(e) => return Self::errno(e),
            },
        };
        // type, bsize, blocks, bfree, bavail, files, ffree, fsid, namelen, frsize, flags (ST_RDONLY), spare
        let words = [magic, block, total, free, free, 0, 0, 0, 255, block, read_only, 0, 0, 0, 0];
        self.put(address, &words.map(u64::to_le_bytes).concat())
    }
}
