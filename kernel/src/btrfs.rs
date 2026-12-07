//! btrfs, read only. Offsets follow the kernel.org btrfs on-disk format
//! documentation. One device, profiles single, DUP and RAID1 (one copy is
//! read); subvolumes show up as folders; files stored plain or zlib
//! compressed (inline, regular and preallocated extents). Checksums are not
//! verified, the log tree is not replayed. Every on-disk value is untrusted.

use crate::block::Result;
use crate::crypto::{inflate, lzo, zstd};
use crate::fs::{DirEntry, FileSystem, Kind};
use crate::part::Volume;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

fn max_file() -> u64 {
    crate::mem::file_limit()
}
const BAD: &str = "damaged btrfs filesystem";
const SUPER_OFFSET: u64 = 0x10000;
const HEADER: usize = 101;

const INODE_ITEM: u8 = 1;
const DIR_INDEX: u8 = 96;
const EXTENT_DATA: u8 = 108;
const ROOT_ITEM: u8 = 132;
const DIR_ITEM: u8 = 84;
const CHUNK_ITEM: u8 = 228;

// block group types
const UNSUPPORTED_PROFILES: u64 = 0x8 | 0x40 | 0x80 | 0x100; // RAID0, RAID10, RAID5, RAID6
// incompat flags: RAID56, ZONED, EXTENT_TREE_V2 are not supported
const UNSUPPORTED_INCOMPAT: u64 = 0x80 | 0x1000 | 0x2000;

fn le16(b: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(b.get(at..at + 2).ok_or(BAD)?.try_into().unwrap()))
}
fn le32(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(b.get(at..at + 4).ok_or(BAD)?.try_into().unwrap()))
}
fn le64(b: &[u8], at: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(b.get(at..at + 8).ok_or(BAD)?.try_into().unwrap()))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    object: u64,
    kind: u8,
    offset: u64,
}

impl Key {
    fn read(b: &[u8], at: usize) -> Result<Key> {
        Ok(Key { object: le64(b, at)?, kind: *b.get(at + 8).ok_or(BAD)?, offset: le64(b, at + 9)? })
    }
    const fn new(object: u64, kind: u8, offset: u64) -> Key {
        Key { object, kind, offset }
    }
}

#[derive(Clone, Copy)]
struct Chunk {
    start: u64,
    length: u64,
    physical: u64,
}

#[derive(Clone, Copy)]
struct Tree {
    id: u64,
    bytenr: u64,
}

struct Btrfs {
    volume: Volume,
    node_size: usize,
    chunks: Vec<Chunk>,
    root_tree: Tree,
    default_subvolume: u64,
    trees: Vec<Tree>,
}

/// A file or folder: the tree (subvolume) it lives in and its inode number.
#[derive(Clone, Copy)]
struct Node {
    tree: u64,
    ino: u64,
}

struct Inode {
    mode: u32,
    size: u64,
}

impl Btrfs {
    fn physical(&self, logical: u64) -> Result<u64> {
        for c in &self.chunks {
            if logical >= c.start && logical - c.start < c.length {
                return Ok(c.physical + (logical - c.start));
            }
        }
        Err("damaged btrfs: unmapped block")
    }

    fn read_at(&self, offset: u64, out: &mut [u8]) -> Result<()> {
        let first = offset / 512;
        let skip = (offset % 512) as usize;
        let mut buffer = alloc::vec![0u8; (skip + out.len()).div_ceil(512) * 512];
        self.volume.read(first, &mut buffer)?;
        out.copy_from_slice(&buffer[skip..skip + out.len()]);
        Ok(())
    }

    /// Reads `out.len()` bytes at a logical address, which may span chunks.
    fn read_logical(&self, mut logical: u64, mut out: &mut [u8]) -> Result<()> {
        while !out.is_empty() {
            let chunk = self
                .chunks
                .iter()
                .find(|c| logical >= c.start && logical - c.start < c.length)
                .ok_or("damaged btrfs: unmapped block")?;
            let here = ((chunk.length - (logical - chunk.start)) as usize).min(out.len());
            let (head, rest) = out.split_at_mut(here);
            self.read_at(chunk.physical + (logical - chunk.start), head)?;
            logical += here as u64;
            out = rest;
        }
        Ok(())
    }

    fn tree_block(&self, logical: u64) -> Result<Vec<u8>> {
        let mut block = alloc::vec![0u8; self.node_size];
        self.read_logical(logical, &mut block)?;
        if le64(&block, 48)? != logical {
            return Err("damaged btrfs: wrong tree block");
        }
        Ok(block)
    }

    /// All items of a tree with `low <= key <= high`, in key order.
    fn search(&self, tree: Tree, low: Key, high: Key) -> Result<Vec<(Key, Vec<u8>)>> {
        let mut out = Vec::new();
        self.descend(tree.bytenr, low, high, &mut out, 0)?;
        Ok(out)
    }

    fn descend(&self, logical: u64, low: Key, high: Key, out: &mut Vec<(Key, Vec<u8>)>, depth: u32) -> Result<()> {
        if depth > 10 || out.len() > 1 << 20 {
            return Err(BAD);
        }
        let block = self.tree_block(logical)?;
        let (count, level) = (le32(&block, 96)? as usize, block[100]);
        if level == 0 {
            if HEADER + count * 25 > block.len() {
                return Err(BAD);
            }
            for i in 0..count {
                let at = HEADER + i * 25;
                let key = Key::read(&block, at)?;
                if key < low {
                    continue;
                }
                if key > high {
                    break;
                }
                let (offset, size) = (le32(&block, at + 17)? as usize, le32(&block, at + 21)? as usize);
                let data = block.get(HEADER + offset..HEADER + offset + size).ok_or(BAD)?;
                out.push((key, data.to_vec()));
            }
            return Ok(());
        }
        if HEADER + count * 33 > block.len() {
            return Err(BAD);
        }
        for i in 0..count {
            let at = HEADER + i * 33;
            let key = Key::read(&block, at)?;
            if key > high {
                break;
            }
            // the child covers keys up to the next one
            if i + 1 < count && Key::read(&block, at + 33)? <= low {
                continue;
            }
            self.descend(le64(&block, at + 17)?, low, high, out, depth + 1)?;
        }
        Ok(())
    }

    fn tree(&mut self, id: u64) -> Result<Tree> {
        if id == 5 || self.trees.iter().any(|t| t.id == id) || id >= 256 {
            if let Some(t) = self.trees.iter().find(|t| t.id == id) {
                return Ok(*t);
            }
            let items = self.search(self.root_tree, Key::new(id, ROOT_ITEM, 0), Key::new(id, ROOT_ITEM, u64::MAX))?;
            let (_, root) = items.last().ok_or("not found")?;
            let tree = Tree { id, bytenr: le64(root, 176)? };
            self.trees.push(tree);
            return Ok(tree);
        }
        Err(BAD)
    }

    fn inode(&mut self, node: Node) -> Result<Inode> {
        let tree = self.tree(node.tree)?;
        let items = self.search(tree, Key::new(node.ino, INODE_ITEM, 0), Key::new(node.ino, INODE_ITEM, 0))?;
        let (_, data) = items.first().ok_or("not found")?;
        Ok(Inode { size: le64(data, 16)?, mode: le32(data, 52)? })
    }

    /// Names, kinds and nodes in a folder.
    fn entries(&mut self, dir: Node) -> Result<Vec<(String, Node)>> {
        let tree = self.tree(dir.tree)?;
        let items = self.search(tree, Key::new(dir.ino, DIR_INDEX, 0), Key::new(dir.ino, DIR_INDEX, u64::MAX))?;
        let mut out = Vec::new();
        for (_, data) in items {
            let mut at = 0;
            while at + 30 <= data.len() {
                let location = Key::read(&data, at)?;
                let (data_len, name_len) = (le16(&data, at + 25)? as usize, le16(&data, at + 27)? as usize);
                let name = data.get(at + 30..at + 30 + name_len).ok_or(BAD)?;
                // a subvolume is entered at the root folder of its own tree
                let node = if location.kind == ROOT_ITEM {
                    Node { tree: location.object, ino: 256 }
                } else {
                    Node { tree: dir.tree, ino: location.object }
                };
                out.push((String::from_utf8_lossy(name).into_owned(), node));
                at += 30 + name_len + data_len;
            }
        }
        Ok(out)
    }

    fn lookup(&mut self, path: &str) -> Result<Node> {
        let mut node = Node { tree: self.default_subvolume, ino: 256 };
        for part in path.split('/').filter(|p| !p.is_empty()) {
            if self.inode(node)?.mode & 0xF000 != 0x4000 {
                return Err("not a directory");
            }
            node = self.entries(node)?.into_iter().find(|(name, _)| name == part).ok_or("not found")?.1;
        }
        Ok(node)
    }

    fn content(&mut self, node: Node, max: u64) -> Result<Vec<u8>> {
        let size = self.inode(node)?.size.min(max);
        let tree = self.tree(node.tree)?;
        let items = self.search(tree, Key::new(node.ino, EXTENT_DATA, 0), Key::new(node.ino, EXTENT_DATA, u64::MAX))?;
        let mut out = alloc::vec![0u8; size as usize];
        for (key, e) in items {
            if key.offset >= size {
                continue;
            }
            let (ram, compression, kind) = (le64(&e, 8)?, *e.get(16).ok_or(BAD)?, *e.get(20).ok_or(BAD)?);
            if *e.get(17).ok_or(BAD)? != 0 || le16(&e, 18)? != 0 {
                return Err("btrfs: encrypted or specially encoded extent");
            }
            let piece: Vec<u8> = match kind {
                0 => {
                    let raw = e.get(21..).ok_or(BAD)?;
                    Self::decode(raw, compression, ram)?
                }
                1 => {
                    let (disk, disk_len, skip, num) = (le64(&e, 21)?, le64(&e, 29)?, le64(&e, 37)?, le64(&e, 45)?);
                    if disk == 0 {
                        continue; // a hole
                    }
                    if num > max_file() || disk_len > 2 * max_file() || skip > ram.max(num) + disk_len {
                        return Err(BAD);
                    }
                    if compression == 0 {
                        let mut buffer = alloc::vec![0u8; num as usize];
                        self.read_logical(disk + skip, &mut buffer)?;
                        buffer
                    } else {
                        let mut raw = alloc::vec![0u8; disk_len as usize];
                        self.read_logical(disk, &mut raw)?;
                        let all = Self::decode(&raw, compression, ram)?;
                        all.get(skip as usize..(skip + num) as usize).ok_or(BAD)?.to_vec()
                    }
                }
                _ => continue, // preallocated: zeros
            };
            let start = key.offset as usize;
            let length = piece.len().min(out.len() - start);
            out[start..start + length].copy_from_slice(&piece[..length]);
        }
        Ok(out)
    }

    /// btrfs LZO: a total length, then pieces of one sector each (length and LZO1X data),
    /// none of which crosses a 4 KiB page.
    fn lzo(raw: &[u8], ram: u64) -> Result<Vec<u8>> {
        let total = (le32(raw, 0)? as usize).min(raw.len());
        let mut out = Vec::new();
        let mut at = 4;
        while at + 4 <= total && (out.len() as u64) < ram {
            if 4096 - at % 4096 < 4 {
                at = at.next_multiple_of(4096);
                continue;
            }
            let length = le32(raw, at)? as usize;
            at += 4;
            let piece = raw.get(at..at + length).ok_or(BAD)?;
            out.extend_from_slice(&lzo::decompress(piece, 8192)?);
            at += length;
            if out.len() as u64 > ram.min(max_file()) + 8192 {
                return Err(BAD);
            }
        }
        out.truncate(ram as usize);
        Ok(out)
    }

    fn decode(raw: &[u8], compression: u8, ram: u64) -> Result<Vec<u8>> {
        match compression {
            0 => Ok(raw.to_vec()),
            1 => {
                // the stream may hold the zero padding of the last page: cut at ram_bytes
                let mut data = inflate::zlib_decompress(raw, ram.min(max_file()) as usize + 65536)?;
                data.truncate(ram as usize);
                Ok(data)
            }
            3 => {
                let mut data = zstd::decompress(raw, ram.min(max_file()) as usize + 65536)?;
                data.truncate(ram as usize);
                Ok(data)
            }
            2 => Self::lzo(raw, ram),
            _ => Err("btrfs: unknown compression"),
        }
    }
}

impl FileSystem for Btrfs {
    fn name(&self) -> &'static str {
        "btrfs"
    }

    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let directory = self.lookup(path)?;
        if self.inode(directory)?.mode & 0xF000 != 0x4000 {
            return Err("not a directory");
        }
        let mut out = Vec::new();
        for (name, node) in self.entries(directory)? {
            let inode = self.inode(node)?;
            let kind = match inode.mode & 0xF000 {
                0x4000 => Kind::Directory,
                0xA000 => Kind::Symlink(
                    self.content(node, 4096).map(|d| String::from_utf8_lossy(&d).into_owned()).unwrap_or_default(),
                ),
                _ => Kind::File,
            };
            out.push(DirEntry { name, kind, size: inode.size });
        }
        Ok(out)
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        let node = self.lookup(path)?;
        let inode = self.inode(node)?;
        match inode.mode & 0xF000 {
            0x8000 => {
                if inode.size > max_file() {
                    return Err("file too big for DerpOS (64 MiB)");
                }
                self.content(node, max_file())
            }
            0x4000 => Err("is a directory"),
            0xA000 => Err("is a symbolic link (not followed yet)"),
            _ => Err("not a regular file"),
        }
    }
}

/// Ok(None) means "this is not btrfs".
pub fn mount(volume: &Volume, writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
    if volume.sectors < 256 {
        return Ok(None);
    }
    let mut sb = alloc::vec![0u8; 4096];
    volume.read(SUPER_OFFSET / 512, &mut sb)?;
    if &sb[0x40..0x48] != b"_BHRfS_M" {
        return Ok(None);
    }
    if writable {
        return Err("btrfs can only be read (mount without -w)");
    }
    let (root, chunk_root, log_root) = (le64(&sb, 0x50)?, le64(&sb, 0x58)?, le64(&sb, 0x60)?);
    let (node_size, devices, incompat) = (le32(&sb, 0x94)? as usize, le64(&sb, 0x88)?, le64(&sb, 0xBC)?);
    let array_size = le32(&sb, 0xA0)? as usize;
    if !(4096..=65536).contains(&node_size) || !node_size.is_power_of_two() || array_size > 2048 {
        return Err("damaged btrfs superblock");
    }
    if incompat & UNSUPPORTED_INCOMPAT != 0 || devices != 1 {
        return Err("unsupported btrfs features (several devices, RAID5/6 or zoned)");
    }
    if log_root != 0 {
        return Err("btrfs log needs replay: boot Linux and unmount cleanly");
    }
    let mut btrfs = Btrfs {
        volume: volume.clone(),
        node_size,
        chunks: Vec::new(),
        root_tree: Tree { id: 1, bytenr: root },
        default_subvolume: 5,
        trees: Vec::new(),
    };
    // the first chunks come with the superblock, the rest from the chunk tree
    let array = sb.get(0x32B..0x32B + array_size).ok_or(BAD)?;
    let mut at = 0;
    while at + 17 + 48 <= array.len() {
        let key = Key::read(array, at)?;
        let stripes = le16(array, at + 17 + 44)? as usize;
        if key.kind != CHUNK_ITEM || stripes == 0 || at + 17 + 48 + stripes * 32 > array.len() {
            return Err(BAD);
        }
        btrfs.add_chunk(key.offset, &array[at + 17..])?;
        at += 17 + 48 + stripes * 32;
    }
    let chunk_tree = Tree { id: 3, bytenr: chunk_root };
    for (key, data) in btrfs.search(chunk_tree, Key::new(256, CHUNK_ITEM, 0), Key::new(256, CHUNK_ITEM, u64::MAX))? {
        btrfs.add_chunk(key.offset, &data)?;
    }
    // the default subvolume: normally the one with id 5
    let default = btrfs.search(btrfs.root_tree, Key::new(6, DIR_ITEM, 0), Key::new(6, DIR_ITEM, u64::MAX))?;
    if let Some((_, data)) = default.first() {
        let location = Key::read(data, 0)?;
        if location.kind == ROOT_ITEM {
            btrfs.default_subvolume = location.object;
        }
    }
    if btrfs.inode(Node { tree: btrfs.default_subvolume, ino: 256 })?.mode & 0xF000 != 0x4000 {
        return Err("damaged btrfs: no root directory");
    }
    Ok(Some(Box::new(btrfs)))
}

impl Btrfs {
    fn add_chunk(&mut self, start: u64, item: &[u8]) -> Result<()> {
        let (length, kind) = (le64(item, 0)?, le64(item, 24)?);
        if kind & UNSUPPORTED_PROFILES != 0 {
            return Err("unsupported btrfs profile (RAID0, RAID10, RAID5 or RAID6)");
        }
        let physical = le64(item, 48 + 8)?; // the first stripe
        if length == 0 || self.chunks.iter().any(|c| c.start == start) {
            return Ok(());
        }
        self.chunks.push(Chunk { start, length, physical });
        Ok(())
    }
}
