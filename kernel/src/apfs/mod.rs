//! APFS (macOS), read only, after Apple's "Apple File System Reference". A container with one volume shows that
//! volume; with several, the root lists them as folders. Not supported: encrypted volumes, sealed system volumes,
//! Fusion drives, snapshots, transparently compressed files (their format is not part of the reference).
//! Names are compared as stored (on volumes that ignore case without regard to it), without Unicode normalization.

mod btree;
mod container;
mod format;
mod records;

use crate::block::Result;
use crate::fs::{DirEntry, FileSystem, Kind, Walk};
use crate::part::Volume;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use container::{Container, Fs};
use records::{Extent, Inode};

const ROOT_FOLDER: u64 = 2;
const TYPE_MASK: u16 = 0xF000;
const DIRECTORY: u16 = 0x4000;
const REGULAR: u16 = 0x8000;
const SYMLINK: u16 = 0xA000;

struct Apfs {
    container: Container,
    volumes: Vec<Fs>,
    /// The extents of the file read last: (volume, data stream, extents).
    last: Option<(usize, u64, Vec<Extent>)>,
    /// The path looked up last and what it named: a file read in pieces is not searched for each time.
    found: Option<(String, Target)>,
}

/// What a path names.
#[derive(Clone, Copy)]
enum Target {
    /// The list of volumes (containers with several).
    Volumes,
    Object {
        volume: usize,
        id: u64,
        inode: Inode,
    },
}

impl Apfs {
    fn same(fs: &Fs, a: &str, b: &str) -> bool {
        a == b
            || (fs.case_insensitive
                && a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase)))
    }

    fn usable(&self, volume: usize) -> Result<&Fs> {
        let fs = &self.volumes[volume];
        fs.refused.map_or(Ok(fs), Err)
    }

    fn lookup(&mut self, path: &str) -> Result<Target> {
        if let Some((last, target)) = &self.found
            && last == path
        {
            return Ok(*target);
        }
        let target = self.search_path(path)?;
        self.found = Some((String::from(path), target));
        Ok(target)
    }

    fn search_path(&mut self, path: &str) -> Result<Target> {
        let mut parts = path.split('/').filter(|p| !p.is_empty()).peekable();
        let volume = if self.volumes.len() == 1 {
            0
        } else {
            let Some(first) = parts.next() else { return Ok(Target::Volumes) };
            self.volumes.iter().position(|fs| Self::same(fs, &fs.name, first)).ok_or("not found")?
        };
        self.usable(volume)?;
        let fs = &self.volumes[volume];
        let mut id = ROOT_FOLDER;
        let mut inode = self.container.inode(fs, id)?;
        let mut walk = Walk::new(ROOT_FOLDER);
        for part in parts {
            if inode.mode & TYPE_MASK != DIRECTORY {
                return Err("not a directory");
            }
            let mut children = self.container.children(fs, id)?;
            let at = children
                .iter()
                .position(|c| c.name == part)
                .or_else(|| children.iter().position(|c| Self::same(fs, &c.name, part)))
                .ok_or("not found")?;
            id = children.swap_remove(at).id;
            walk.enter(id)?;
            inode = self.container.inode(fs, id)?;
        }
        Ok(Target::Object { volume, id, inode })
    }

    fn entry(&mut self, volume: usize, name: String, id: u64, inode: &Inode) -> Result<DirEntry> {
        let fs = &self.volumes[volume];
        let (kind, size) = match inode.mode & TYPE_MASK {
            DIRECTORY => (Kind::Directory, 0),
            SYMLINK => {
                let target = self.container.attribute(fs, id, "com.apple.fs.symlink")?;
                let target = target.ok_or("damaged APFS filesystem (a link without its target)")?;
                let target = target.split(|&b| b == 0).next().unwrap_or_default();
                (Kind::Symlink(String::from_utf8_lossy(target).into_owned()), target.len() as u64)
            }
            _ => (Kind::File, inode.size),
        };
        Ok(DirEntry { name, kind, size })
    }

    /// The volumes as folders; names a path cannot hold are replaced, and doubles numbered.
    fn volume_folders(&self) -> Vec<DirEntry> {
        self.volumes.iter().map(|fs| DirEntry { name: fs.name.clone(), kind: Kind::Directory, size: 0 }).collect()
    }

    /// Volume, data stream and size of a file that can be read.
    fn file(&mut self, path: &str) -> Result<(usize, u64, u64)> {
        let Target::Object { volume, inode, .. } = self.lookup(path)? else { return Err("is a directory") };
        match inode.mode & TYPE_MASK {
            REGULAR => {}
            DIRECTORY => return Err("is a directory"),
            SYMLINK => return Err("is a symbolic link"),
            _ => return Err("not a regular file"),
        }
        if inode.compressed {
            return Err("compressed (decmpfs) file: not supported");
        }
        Ok((volume, inode.stream, inode.size))
    }

    /// Fills `out` (zeros so far) with the bytes of a stream from `offset` on; holes stay zero.
    fn fill(&mut self, volume: usize, stream: u64, offset: u64, out: &mut [u8]) -> Result<()> {
        if !self.last.as_ref().is_some_and(|l| l.0 == volume && l.1 == stream) {
            let extents = self.container.extents(&self.volumes[volume], stream)?;
            self.last = Some((volume, stream, extents));
        }
        let Some((_, _, extents)) = &self.last else { return Ok(()) };
        let end = offset.saturating_add(out.len() as u64);
        let first = extents.partition_point(|e| e.offset + e.length <= offset);
        for extent in extents[first..].iter().take_while(|e| e.offset < end) {
            let from = offset.max(extent.offset);
            let to = end.min(extent.offset + extent.length);
            if extent.block == 0 || from >= to {
                continue;
            }
            let at = extent.block * self.container.block_size as u64 + (from - extent.offset);
            self.container.read_bytes(at, &mut out[(from - offset) as usize..(to - offset) as usize])?;
        }
        Ok(())
    }
}

impl FileSystem for Apfs {
    fn name(&self) -> &'static str {
        "APFS"
    }

    fn case_sensitive(&self) -> bool {
        self.volumes.iter().filter(|fs| fs.refused.is_none()).all(|fs| !fs.case_insensitive)
    }

    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let (volume, id) = match self.lookup(path)? {
            Target::Volumes => return Ok(self.volume_folders()),
            Target::Object { volume, id, inode } if inode.mode & TYPE_MASK == DIRECTORY => (volume, id),
            Target::Object { .. } => return Err("not a directory"),
        };
        let mut children = self.container.children(&self.volumes[volume], id)?;
        // the tree keeps hashed names in the order of their hashes
        children.sort_by(|a, b| a.name.cmp(&b.name));
        let mut out = Vec::new();
        out.try_reserve_exact(children.len()).map_err(|_| "APFS folder with too many entries")?;
        for child in children {
            let inode = self.container.inode(&self.volumes[volume], child.id)?;
            // only a link without a readable target fails here: it is left out, and `stat` on it says why
            if let Ok(entry) = self.entry(volume, child.name, child.id, &inode) {
                out.push(entry);
            }
        }
        Ok(out)
    }

    fn stat(&mut self, path: &str) -> Result<DirEntry> {
        let name = String::from(path.trim_end_matches('/').rsplit('/').next().unwrap_or_default());
        Ok(match self.lookup(path)? {
            Target::Volumes => DirEntry { name: String::from("/"), kind: Kind::Directory, size: 0 },
            Target::Object { volume, id, inode } => self.entry(volume, name, id, &inode)?,
        })
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        let (volume, stream, size) = self.file(path)?;
        if size > crate::mem::file_limit() {
            return Err("file too big for DerpOS");
        }
        let mut out = Vec::new();
        out.try_reserve_exact(size as usize).map_err(|_| "file too big for DerpOS")?;
        out.resize(size as usize, 0);
        self.fill(volume, stream, 0, &mut out)?;
        Ok(out)
    }

    fn ranges(&self) -> bool {
        true
    }

    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize> {
        let (volume, stream, size) = self.file(path)?;
        let length = size.saturating_sub(offset).min(out.len() as u64) as usize;
        let out = &mut out[..length];
        out.fill(0);
        self.fill(volume, stream, offset, out)?;
        Ok(length)
    }
}

/// Volume names become folder names: what a path cannot hold is replaced and doubles are told apart.
fn folder_names(volumes: &mut [Fs]) {
    for i in 0..volumes.len() {
        let mut name: String =
            volumes[i].name.chars().map(|c| if c == '/' || c.is_control() { '_' } else { c }).collect();
        if matches!(name.as_str(), "" | "." | "..") {
            name = format!("volume {}", i + 1);
        }
        while volumes[..i].iter().any(|fs| fs.name.to_lowercase() == name.to_lowercase()) {
            name.push_str(&format!(" ({})", i + 1));
        }
        volumes[i].name = name;
    }
}

/// Ok(None) means "this is not APFS".
pub fn mount(volume: &Volume, writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
    if volume.sectors < 8 {
        return Ok(None);
    }
    let mut first = [0u8; 512];
    volume.read(0, &mut first)?;
    if first.get(32..36) != Some(container::MAGIC) {
        return Ok(None);
    }
    if writable {
        return Err("APFS can only be read (mount without -w)");
    }
    let (container, mut volumes) = Container::open(volume, &first)?;
    folder_names(&mut volumes);
    let mut apfs = Apfs { container, volumes, last: None, found: None };
    // the root must be there, so that a damaged tree is said at once
    for fs in &mut apfs.volumes {
        if fs.refused.is_none() {
            fs.refused = apfs.container.inode(fs, ROOT_FOLDER).err();
        }
    }
    if apfs.volumes.iter().all(|fs| fs.refused.is_some()) {
        return Err(apfs.volumes.first().and_then(|fs| fs.refused).unwrap_or("APFS container without volumes"));
    }
    Ok(Some(Box::new(apfs)))
}
