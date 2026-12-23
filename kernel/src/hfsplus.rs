//! HFS+ and HFSX (macOS Extended), read only. Offsets follow Apple's
//! Technical Note TN1150: everything is big endian. Files and folders from
//! the catalog B-tree, files with more than eight extents through the extents
//! overflow tree. Names are UTF-16 as stored (macOS stores them decomposed).
//! Not supported: the old HFS wrapper, hard links, compressed (decmpfs) files,
//! a journal that needs replay. Every on-disk value is untrusted.

use crate::block::Result;
use crate::fs::Walk;
use crate::fs::{DirEntry, FileSystem, Kind};
use crate::part::Volume;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

fn max_file() -> u64 {
    crate::mem::file_limit()
}
const BAD: &str = "damaged HFS+ filesystem";
const ROOT: u32 = 2;
const CATALOG_ID: u32 = 4;

fn be16(b: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_be_bytes(b.get(at..at + 2).ok_or(BAD)?.try_into().unwrap()))
}
fn be32(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(b.get(at..at + 4).ok_or(BAD)?.try_into().unwrap()))
}
fn be64(b: &[u8], at: usize) -> Result<u64> {
    Ok(u64::from_be_bytes(b.get(at..at + 8).ok_or(BAD)?.try_into().unwrap()))
}

/// Where the bytes of a fork lie: (first block, block count) pieces, in order.
#[derive(Clone, Default)]
struct Fork {
    size: u64,
    blocks: u64,
    extents: Vec<(u32, u32)>,
}

impl Fork {
    fn read(b: &[u8], at: usize) -> Result<Fork> {
        let mut extents = Vec::new();
        for i in 0..8 {
            let (start, count) = (be32(b, at + 16 + i * 8)?, be32(b, at + 20 + i * 8)?);
            if count != 0 {
                extents.push((start, count));
            }
        }
        Ok(Fork { size: be64(b, at)?, blocks: be32(b, at + 12)? as u64, extents })
    }
    fn mapped(&self) -> u64 {
        self.extents.iter().map(|e| e.1 as u64).sum()
    }
}

struct Hfs {
    volume: Volume,
    block_size: u64,
    total_blocks: u64,
    case_sensitive: bool,
    catalog: Fork,
    node_size: usize,
    root_node: u32,
}

struct Entry {
    name: String,
    folder: bool,
    id: u32,
    size: u64,
    mode: u16,
    compressed: bool,
    fork: Fork,
}

impl Hfs {
    fn read_at(&self, offset: u64, out: &mut [u8]) -> Result<()> {
        let first = offset / 512;
        let skip = (offset % 512) as usize;
        let mut buffer = alloc::vec![0u8; (skip + out.len()).div_ceil(512) * 512];
        self.volume.read(first, &mut buffer)?;
        out.copy_from_slice(&buffer[skip..skip + out.len()]);
        Ok(())
    }

    /// Reads `out.len()` bytes at `offset` of a fork (zeros past its mapped blocks are an error).
    fn read_fork(&self, fork: &Fork, mut offset: u64, mut out: &mut [u8]) -> Result<()> {
        while !out.is_empty() {
            let mut start = 0u64; // byte offset of the current extent in the fork
            let mut found = false;
            for &(block, count) in &fork.extents {
                let length = count as u64 * self.block_size;
                if offset < start + length {
                    if block as u64 + count as u64 > self.total_blocks {
                        return Err("damaged HFS+: block out of range");
                    }
                    let inside = offset - start;
                    let here = ((length - inside) as usize).min(out.len());
                    let (head, rest) = out.split_at_mut(here);
                    self.read_at(block as u64 * self.block_size + inside, head)?;
                    offset += here as u64;
                    out = rest;
                    found = true;
                    break;
                }
                start += length;
            }
            if !found {
                return Err("damaged HFS+: data beyond the extents");
            }
        }
        Ok(())
    }

    fn node(&self, fork: &Fork, number: u32, size: usize) -> Result<Vec<u8>> {
        let mut node = alloc::vec![0u8; size];
        self.read_fork(fork, number as u64 * size as u64, &mut node)?;
        Ok(node)
    }

    /// Record `i` of a node: its bytes from the start of the record to the start of the free space.
    fn record<'a>(node: &'a [u8], i: usize) -> Result<&'a [u8]> {
        let at = node.len().checked_sub(2 * (i + 1)).ok_or(BAD)?;
        let start = be16(node, at)? as usize;
        // the last record has no offset after it (a node of two bytes or fewer must not underflow here)
        let end = at.checked_sub(2).and_then(|a| be16(node, a).ok()).map_or(node.len(), usize::from);
        node.get(start..end.max(start)).ok_or(BAD)
    }

    /// Calls `visit` for every leaf record whose key has this parent folder.
    fn scan(&self, parent: u32, visit: &mut dyn FnMut(&[u8]) -> Result<bool>) -> Result<()> {
        // down to the leaf where this parent's records start
        let mut number = self.root_node;
        for _ in 0..16 {
            let node = self.node(&self.catalog, number, self.node_size)?;
            let (kind, count) = (node[8] as i8, be16(&node, 10)? as usize);
            if kind == -1 {
                break;
            }
            if kind != 0 || count == 0 {
                return Err(BAD);
            }
            let mut child = None;
            for i in 0..count {
                let record = Self::record(&node, i)?;
                let key_parent = be32(record, 2)?;
                let key_length = be16(record, 0)? as usize;
                let pointer = be32(record, (2 + key_length + 1) & !1)?;
                if key_parent < parent || child.is_none() {
                    child = Some(pointer);
                }
                if key_parent >= parent {
                    break;
                }
            }
            number = child.ok_or(BAD)?;
        }
        // along the leaves: a node is visited once, so a chain that runs in a circle ends at the number of nodes
        let nodes = self.catalog.size / self.node_size as u64;
        let mut guard = 0u64;
        loop {
            if u64::from(number) >= nodes || guard > nodes {
                return Err(BAD);
            }
            let node = self.node(&self.catalog, number, self.node_size)?;
            if node[8] as i8 != -1 {
                return Err(BAD);
            }
            let count = be16(&node, 10)? as usize;
            for i in 0..count {
                let record = Self::record(&node, i)?;
                let key_parent = be32(record, 2)?;
                if key_parent < parent {
                    continue;
                }
                if key_parent > parent {
                    return Ok(());
                }
                if !visit(record)? {
                    return Ok(());
                }
            }
            number = be32(&node, 0)?; // the next leaf
            guard += 1;
            if number == 0 {
                return Ok(());
            }
        }
    }

    fn entries(&self, folder: u32) -> Result<Vec<Entry>> {
        let mut out = Vec::new();
        self.scan(folder, &mut |record| {
            let key_length = be16(record, 0)? as usize;
            let name_length = be16(record, 6)? as usize;
            let units: Vec<u16> = (0..name_length).map(|i| be16(record, 8 + 2 * i)).collect::<Result<_>>()?;
            let data = record.get((2 + key_length + 1) & !1..).ok_or(BAD)?;
            let kind = be16(data, 0)? as i16;
            if kind != 1 && kind != 2 {
                return Ok(true); // thread records
            }
            let name: String = char::decode_utf16(units).map(|c| c.unwrap_or('\u{FFFD}')).collect();
            let mode = be16(data, 42)?;
            if kind == 1 {
                out.push(Entry {
                    name,
                    folder: true,
                    id: be32(data, 8)?,
                    size: 0,
                    mode,
                    compressed: false,
                    fork: Fork::default(),
                });
            } else {
                let fork = Fork::read(data, 88)?;
                out.push(Entry {
                    name,
                    folder: false,
                    id: be32(data, 8)?,
                    size: fork.size,
                    mode,
                    compressed: *data.get(41).ok_or(BAD)? & 0x20 != 0,
                    fork,
                });
            }
            Ok(true)
        })?;
        Ok(out)
    }

    fn same(&self, a: &str, b: &str) -> bool {
        if self.case_sensitive {
            a == b
        } else {
            a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
        }
    }

    /// The entry at a path; None for the root folder.
    fn lookup(&self, path: &str) -> Result<Option<Entry>> {
        let mut folder = ROOT;
        let mut current = None;
        let mut walk = Walk::new(ROOT as u64);
        for part in path.split('/').filter(|p| !p.is_empty()) {
            if current.as_ref().is_some_and(|e: &Entry| !e.folder) {
                return Err("not a directory");
            }
            let entry = self.entries(folder)?.into_iter().find(|e| self.same(&e.name, part)).ok_or("not found")?;
            folder = entry.id;
            walk.enter(folder as u64)?;
            current = Some(entry);
        }
        Ok(current)
    }

    /// All extents of a file, the overflow ones from the extents tree.
    fn complete(&self, fork: &Fork, id: u32, extents_tree: &Fork) -> Result<Fork> {
        let mut fork = fork.clone();
        let mut guard = 0;
        while fork.mapped() < fork.blocks {
            // find the record for (this file, data fork, first block not yet mapped)
            let wanted = fork.mapped() as u32;
            let header = self.node(extents_tree, 0, 512.min(self.node_size_of(extents_tree)?))?;
            let node_size = be16(&header, 32)? as usize;
            let mut number = be32(&header, 24)?; // first leaf
            let mut added = false;
            let mut visited = 0;
            'leaves: while number != 0 && visited < 1 << 20 {
                visited += 1;
                let node = self.node(extents_tree, number, node_size)?;
                for i in 0..be16(&node, 10)? as usize {
                    let record = Self::record(&node, i)?;
                    if record.get(2).copied() == Some(0) && be32(record, 4)? == id && be32(record, 8)? == wanted {
                        for j in 0..8 {
                            let (start, count) = (be32(record, 12 + j * 8)?, be32(record, 16 + j * 8)?);
                            if count != 0 {
                                fork.extents.push((start, count));
                            }
                        }
                        added = true;
                        break 'leaves;
                    }
                }
                number = be32(&node, 0)?;
            }
            guard += 1;
            if !added || guard > 4096 {
                return Err("damaged HFS+: missing extents");
            }
        }
        Ok(fork)
    }

    fn node_size_of(&self, fork: &Fork) -> Result<usize> {
        let mut head = [0u8; 40];
        self.read_fork(fork, 0, &mut head)?;
        Ok(be16(&head, 32)? as usize)
    }
}

impl FileSystem for Hfs {
    fn case_sensitive(&self) -> bool {
        self.case_sensitive
    }

    fn name(&self) -> &'static str {
        "HFS+"
    }

    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let folder = match self.lookup(path)? {
            None => ROOT,
            Some(e) if e.folder => e.id,
            Some(_) => return Err("not a directory"),
        };
        let mut out = Vec::new();
        for e in self.entries(folder)? {
            let kind = self.kind(&e);
            out.push(DirEntry { name: e.name, kind, size: e.size });
        }
        Ok(out)
    }

    fn stat(&mut self, path: &str) -> Result<DirEntry> {
        Ok(match self.lookup(path)? {
            Some(e) => DirEntry { kind: self.kind(&e), size: e.size, name: e.name },
            None => DirEntry { name: String::from("/"), kind: Kind::Directory, size: 0 },
        })
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        let entry = self.lookup(path)?.ok_or("is a directory")?;
        if entry.folder {
            return Err("is a directory");
        }
        if entry.mode & 0xF000 == 0xA000 {
            return Err("is a symbolic link (not followed yet)");
        }
        if entry.compressed {
            return Err("compressed (decmpfs) file: not supported");
        }
        if entry.size > max_file() {
            return Err("file too big for DerpOS (64 MiB)");
        }
        self.data(&entry, max_file())
    }
}

impl Hfs {
    /// What `list` and `stat` report for an entry; a symbolic link carries its target.
    fn kind(&self, e: &Entry) -> Kind {
        if e.folder {
            Kind::Directory
        } else if e.mode & 0xF000 == 0xA000 {
            Kind::Symlink(self.data(e, 4096).map(|d| String::from_utf8_lossy(&d).into_owned()).unwrap_or_default())
        } else {
            Kind::File
        }
    }

    /// The data fork of a file, at most `max` bytes.
    fn data(&self, entry: &Entry, max: u64) -> Result<Vec<u8>> {
        let extents_tree = self.extents_fork()?;
        let fork = self.complete(&entry.fork, entry.id, &extents_tree)?;
        let mut out = alloc::vec![0u8; entry.size.min(max) as usize];
        self.read_fork(&fork, 0, &mut out)?;
        Ok(out)
    }

    fn extents_fork(&self) -> Result<Fork> {
        let mut sb = [0u8; 1024];
        self.read_at(1024, &mut sb)?;
        Fork::read(&sb, 192)
    }
}

/// Ok(None) means "this is not HFS+".
pub fn mount(volume: &Volume, writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
    if volume.sectors < 16 {
        return Ok(None);
    }
    let mut vh = [0u8; 1024];
    volume.read(2, &mut vh)?;
    let signature = [vh[0], vh[1]];
    if signature != *b"H+" && signature != *b"HX" {
        return Ok(None);
    }
    if writable {
        return Err("HFS+ can only be read (mount without -w)");
    }
    let (attributes, block_size, total_blocks) = (be32(&vh, 4)?, be32(&vh, 40)? as u64, be32(&vh, 44)? as u64);
    if !(512..=1 << 20).contains(&block_size) || !block_size.is_power_of_two() || total_blocks == 0 {
        return Err("damaged HFS+ volume header");
    }
    if attributes & 0x100 == 0 || attributes & 0x800 != 0 {
        return Err("HFS+ volume was not unmounted cleanly: boot macOS once and eject it");
    }
    if attributes & 0x2000 != 0 {
        // journaled: clean only if the journal is empty, which the unmounted bit says
    }
    let catalog = Fork::read(&vh, 272)?;
    let mut hfs = Hfs {
        volume: volume.clone(),
        block_size,
        total_blocks,
        case_sensitive: signature == *b"HX",
        catalog,
        node_size: 0,
        root_node: 0,
    };
    let mut head = alloc::vec![0u8; 512];
    hfs.read_fork(&hfs.catalog, 0, &mut head)?;
    hfs.node_size = be16(&head, 14 + 18)? as usize;
    hfs.root_node = be32(&head, 14 + 2)?;
    if !(512..=65536).contains(&hfs.node_size) || !hfs.node_size.is_power_of_two() || hfs.root_node == 0 {
        return Err("damaged HFS+ catalog");
    }
    // a fragmented catalog continues in the extents tree
    let extents_tree = Fork::read(&vh, 192)?;
    hfs.catalog = hfs.complete(&hfs.catalog, CATALOG_ID, &extents_tree)?;
    if hfs.entries(ROOT).is_err() {
        return Err("damaged HFS+: no root folder");
    }
    Ok(Some(Box::new(hfs)))
}
