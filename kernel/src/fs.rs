//! Filesystem interface. Paths are absolute and normalized ("/", "/a/b"),
//! names are UTF-8.

use crate::block::Result;
use alloc::string::String;
use alloc::vec::Vec;

/// The size of a volume (statfs, `df`): blocks of `block` bytes.
#[derive(Clone, Copy)]
pub struct Space {
    pub block: u64,
    pub total: u64,
    pub free: u64,
}

#[derive(Clone)]
pub enum Kind {
    File,
    Directory,
    Symlink(String),
}

#[derive(Clone)]
pub struct DirEntry {
    pub name: String,
    pub kind: Kind,
    pub size: u64,
}

/// The biggest file a driver without ranged access builds in memory: the sizes come from programs.
const WHOLE_LIMIT: usize = 1 << 30;

// The folders along a path, by the number the file system has for them.

/// A folder that is met again (or is the root again) means the disk is damaged or built to mislead: removing or copying
/// the tree below it would leave that tree, so the path is refused.
pub struct Walk(Vec<u64>);

impl Walk {
    pub fn new(root: u64) -> Walk {
        Walk(alloc::vec![root])
    }

    pub fn enter(&mut self, folder: u64) -> Result<()> {
        if self.0.len() > 256 || self.0.contains(&folder) {
            return Err("directory loop on the disk");
        }
        self.0.push(folder);
        Ok(())
    }
}

/// Adds an entry of a folder to a list: the disk says how many there are, so running out of memory is an error.
pub fn push_entry<T>(out: &mut Vec<T>, entry: T) -> Result<()> {
    if crate::mem::spare() < 1 << 20 || out.try_reserve(1).is_err() {
        return Err("out of memory");
    }
    out.push(entry);
    Ok(())
}

/// A name from the disk as text, likewise without a panic; bytes that are no UTF-8 show as U+FFFD.
pub fn entry_name(bytes: &[u8]) -> Result<String> {
    // the length first, so that nothing has to grow or shrink afterwards
    let bad = |invalid: &[u8]| if invalid.is_empty() { 0 } else { char::REPLACEMENT_CHARACTER.len_utf8() };
    let length = bytes.utf8_chunks().map(|piece| piece.valid().len() + bad(piece.invalid())).sum();
    let mut out = String::new();
    out.try_reserve_exact(length).map_err(|_| "out of memory")?;
    for piece in bytes.utf8_chunks() {
        out.push_str(piece.valid());
        if !piece.invalid().is_empty() {
            out.push(char::REPLACEMENT_CHARACTER);
        }
    }
    Ok(out)
}

pub trait FileSystem: Send {
    fn name(&self) -> &'static str;
    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>>;
    fn read_file(&mut self, path: &str) -> Result<Vec<u8>>;
    fn write_file(&mut self, _path: &str, _data: &[u8]) -> Result<()> {
        Err("read-only filesystem")
    }
    /// Gives a file or folder another name by changing only the directory, without touching its data. `false`: this
    /// driver cannot (for this case), and the caller copies and removes instead.
    fn rename(&mut self, _from: &str, _to: &str) -> Result<bool> {
        Ok(false)
    }
    /// Can `rename` give a file another name in its folder?
    fn renames(&self) -> bool {
        false
    }
    fn mkdir(&mut self, _path: &str) -> Result<()> {
        Err("read-only filesystem")
    }
    fn remove(&mut self, _path: &str) -> Result<()> {
        Err("read-only filesystem")
    }
    /// Size and kind of one path without reading the file. The default looks the name up in its folder.
    fn stat(&mut self, path: &str) -> Result<DirEntry> {
        let path = path.trim_end_matches('/');
        let Some((parent, name)) = path.rsplit_once('/') else {
            return Ok(DirEntry { name: String::from("/"), kind: Kind::Directory, size: 0 });
        };
        if name.is_empty() {
            return Ok(DirEntry { name: String::from("/"), kind: Kind::Directory, size: 0 });
        }
        let entries = self.list(if parent.is_empty() { "/" } else { parent })?;
        if let Some(entry) = entries.into_iter().find(|e| e.name == name) {
            return Ok(entry);
        }
        // names may match without case (FAT, NTFS): the driver's own lookup decides
        if let Ok(data) = self.read_file(path) {
            return Ok(DirEntry { name: String::from(name), kind: Kind::File, size: data.len() as u64 });
        }
        if self.list(path).is_ok() {
            return Ok(DirEntry { name: String::from(name), kind: Kind::Directory, size: 0 });
        }
        Err("no such file or folder")
    }

    /// Does this driver reach into a file without handling all of it? (`read_at`, `write_at` and `set_len` then
    /// touch only the blocks involved.) When false they work on the whole file, which is correct but slow, so
    /// callers do not stream through them.
    fn ranges(&self) -> bool {
        false
    }

    /// Does this file system tell names apart that differ only in case (ext4, btrfs, XFS, DerpFS)? Windows volumes
    /// (FAT, exFAT, NTFS) do not; the Windows layer compares names accordingly.
    fn case_sensitive(&self) -> bool {
        false
    }

    /// Can a listing of this file system name symbolic links? Without them no path needs to be followed.
    fn links(&self) -> bool {
        true
    }

    /// Reads up to `out.len()` bytes at `offset`; returns how many (0 at the end of the file).
    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize> {
        let data = self.read_file(path)?;
        let start = (offset as usize).min(data.len());
        let n = out.len().min(data.len() - start);
        out[..n].copy_from_slice(&data[start..start + n]);
        Ok(n)
    }

    /// Writes `data` at `offset`; the file grows if needed (a gap is filled with zeros).
    fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<()> {
        let mut file = self.read_file(path)?;
        let end = (offset as usize).checked_add(data.len()).ok_or("file too large")?;
        if end > WHOLE_LIMIT {
            return Err("file too large");
        }
        file.try_reserve_exact(end.saturating_sub(file.len())).map_err(|_| "file too large")?;
        if file.len() < end {
            file.resize(end, 0);
        }
        file[offset as usize..end].copy_from_slice(data);
        self.write_file(path, &file)
    }

    /// Cuts the file to `len` bytes or extends it with zeros.
    fn set_len(&mut self, path: &str, len: u64) -> Result<()> {
        let mut file = self.read_file(path)?;
        let len = usize::try_from(len).ok().filter(|&len| len <= WHOLE_LIMIT).ok_or("file too large")?;
        file.try_reserve_exact(len.saturating_sub(file.len())).map_err(|_| "file too large")?;
        file.resize(len, 0);
        self.write_file(path, &file)
    }

    /// Overwrites the free space with zeros (secure delete, #70), in steps: looks at up to `max` blocks from `from`
    /// (0 at the first call) and returns (next `from`, end); done when they are equal. Only DerpFS can.
    fn scrub_free(&mut self, _from: u64, _max: u64) -> Result<(u64, u64)> {
        Err("this filesystem cannot erase its free space (DerpFS only)")
    }

    /// Size and free space, where the driver can tell without looking through the volume.
    fn space(&mut self) -> Option<Space> {
        None
    }

    /// Writes everything out. Called before unmounting.
    fn sync(&mut self) -> Result<()> {
        Ok(())
    }
}

/// A driver without ranged access must refuse the sizes a program may ask for instead of building them in memory.
pub fn selftest() -> bool {
    struct One(Vec<u8>);
    impl FileSystem for One {
        fn name(&self) -> &'static str {
            "one file in memory"
        }
        fn list(&mut self, _path: &str) -> Result<Vec<DirEntry>> {
            Ok(Vec::new())
        }
        fn read_file(&mut self, _path: &str) -> Result<Vec<u8>> {
            Ok(self.0.clone())
        }
        fn write_file(&mut self, _path: &str, data: &[u8]) -> Result<()> {
            self.0 = data.to_vec();
            Ok(())
        }
    }
    let mut one = One(Vec::from(*b"abc"));
    one.write_at("/f", 1 << 40, b"x").is_err()
        && one.write_at("/f", u64::MAX, b"x").is_err()
        && one.set_len("/f", 1 << 40).is_err()
        && one.0 == b"abc"
        && one.write_at("/f", 4, b"x").is_ok()
        && one.0 == b"abc\0x"
        && one.set_len("/f", 2).is_ok()
        && one.0 == b"ab"
        // names that differ in case: one place on a volume that folds case, two on one that does not
        && !one.case_sensitive()
        && crate::files::route::names_match(false, "/a/B.TXT", "/a/b.txt") == 1
        && crate::files::route::names_match(true, "/a/B.TXT", "/a/b.txt") == 0
        && crate::files::route::names_match(true, "/a/b", "/a/b") == 2
        && crate::files::route::names_match(false, "/a/b", "/a/c") == 0
}
