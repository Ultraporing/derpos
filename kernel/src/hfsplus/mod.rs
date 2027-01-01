//! HFS+ and HFSX (macOS Extended). Offsets follow Apple's Technical Note TN1150: everything is big endian.
//! Files and folders are in the catalog B-tree, files with more than eight extents continue in the extents
//! overflow tree. Names are UTF-16, stored decomposed (name.rs). Writing (`mount -w`, write.rs) goes through the
//! journal where the volume has one (journal.rs); see check.rs for all that is refused. Not supported: the old HFS
//! wrapper, hard links, compressed (decmpfs) files. Every on-disk value is untrusted.

use crate::block::Result;
use crate::fs::Walk;
use crate::fs::{DirEntry, FileSystem, Kind, Space};
use crate::part::Volume;
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

mod btree;
mod catalog;
mod check;
mod data;
mod journal;
mod name;
mod node;
mod nodemap;
mod replay;
mod space;
mod txn;
mod write;

use journal::BAD_JOURNAL;
use node::{Key, data_at};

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

    /// Writes the fork into its 80 bytes (the clump size stays); only the first eight extents fit there.
    fn write(&self, out: &mut [u8]) {
        out[0..8].copy_from_slice(&self.size.to_be_bytes());
        out[12..16].copy_from_slice(&(self.blocks as u32).to_be_bytes());
        out[16..80].fill(0);
        for (i, &(start, count)) in self.extents.iter().take(8).enumerate() {
            out[16 + i * 8..20 + i * 8].copy_from_slice(&start.to_be_bytes());
            out[20 + i * 8..24 + i * 8].copy_from_slice(&count.to_be_bytes());
        }
    }

    fn mapped(&self) -> u64 {
        self.extents.iter().map(|e| e.1 as u64).sum()
    }
}

/// The extents of a record of the extents tree.
fn record_extents(record: &[u8]) -> Result<Vec<(u32, u32)>> {
    let mut out = Vec::new();
    for j in 0..8 {
        let (start, count) = (be32(record, 12 + j * 8)?, be32(record, 16 + j * 8)?);
        if count != 0 {
            out.push((start, count));
        }
    }
    Ok(out)
}

struct Hfs {
    volume: Volume,
    block_size: u64,
    total_blocks: u64,
    case_fold: bool,
    /// The volume header as it is to be written.
    header: Vec<u8>,
    catalog: Fork,
    /// Writing: the allocation file and the block ranges (first, end) that are never given away or back.
    bitmap: Fork,
    reserved: Vec<(u64, u64)>,
    writable: bool,
    failed: bool,
    /// Metadata sectors changed by the operation in progress (txn.rs).
    overlay: BTreeMap<u64, Vec<u8>>,
    /// Writing a journaled volume: its journal.
    journal: Option<journal::Journal>,
}

/// An item of a folder: its stored name and the data of its catalog record.
struct Found {
    name: Vec<u16>,
    data: Vec<u8>,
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

/// None for thread records.
fn entry(name: &[u16], data: &[u8]) -> Result<Option<Entry>> {
    let kind = be16(data, 0)?;
    if kind != catalog::FOLDER && kind != catalog::FILE {
        return Ok(None);
    }
    let folder = kind == catalog::FOLDER;
    let fork = if folder { Fork::default() } else { Fork::read(data, 88)? };
    Ok(Some(Entry {
        name: name::show(name),
        folder,
        id: be32(data, 8)?,
        size: fork.size,
        mode: be16(data, 42)?,
        compressed: !folder && *data.get(41).ok_or(BAD)? & 0x20 != 0,
        fork,
    }))
}

impl Hfs {
    fn read_at_volume(&self, offset: u64, out: &mut [u8]) -> Result<()> {
        let first = offset / 512;
        let skip = (offset % 512) as usize;
        let mut buffer = alloc::vec![0u8; (skip + out.len()).div_ceil(512) * 512];
        self.volume.read(first, &mut buffer)?;
        // what the operation in progress has changed
        let end = first + (buffer.len() / 512) as u64;
        for (&sector, bytes) in self.overlay.range(first..end) {
            let at = (sector - first) as usize * 512;
            buffer[at..at + 512].copy_from_slice(bytes);
        }
        out.copy_from_slice(&buffer[skip..skip + out.len()]);
        Ok(())
    }

    /// Byte `offset` of a fork on the volume, and how many bytes follow it in one piece.
    fn locate(&self, fork: &Fork, offset: u64) -> Result<(u64, u64)> {
        let mut start = 0u64; // byte offset of the current extent in the fork
        for &(block, count) in &fork.extents {
            let length = count as u64 * self.block_size;
            if offset < start + length {
                if block as u64 + count as u64 > self.total_blocks {
                    return Err("damaged HFS+: block out of range");
                }
                let inside = offset - start;
                return Ok((block as u64 * self.block_size + inside, length - inside));
            }
            start += length;
        }
        Err("damaged HFS+: data beyond the extents")
    }

    /// Reads `out.len()` bytes at `offset` of a fork (bytes past its mapped blocks are an error).
    fn read_fork(&self, fork: &Fork, mut offset: u64, mut out: &mut [u8]) -> Result<()> {
        while !out.is_empty() {
            let (at, run) = self.locate(fork, offset)?;
            let here = run.min(out.len() as u64) as usize;
            let (head, rest) = out.split_at_mut(here);
            self.read_at_volume(at, head)?;
            offset += here as u64;
            out = rest;
        }
        Ok(())
    }

    fn node(&self, fork: &Fork, number: u32, size: usize) -> Result<Vec<u8>> {
        let mut node = alloc::vec![0u8; size];
        self.read_fork(fork, number as u64 * size as u64, &mut node)?;
        Ok(node)
    }

    /// Calls `visit` for the name and data of every catalog record with this parent folder.
    fn scan(&self, parent: u32, visit: &mut dyn FnMut(Vec<u16>, &[u8]) -> Result<()>) -> Result<()> {
        let tree = self.catalog_tree()?;
        let Some(place) = self.find(&tree, &Key::Catalog(parent, &[]))? else { return Ok(()) };
        // along the leaves: the number of nodes is what the disk says, so only meeting one again ends a circle
        let mut seen = BTreeSet::from([place.number]);
        let mut leaf = place.node;
        loop {
            if leaf.kind != node::LEAF {
                return Err(BAD);
            }
            for record in &leaf.records {
                let key_parent = be32(record, 2)?;
                if key_parent > parent {
                    return Ok(());
                }
                if key_parent == parent {
                    visit(node::key_name(record)?, record.get(data_at(record)?..).ok_or(BAD)?)?;
                }
            }
            if leaf.next == 0 {
                return Ok(());
            }
            if !seen.insert(leaf.next) {
                return Err(BAD);
            }
            leaf = self.load(&tree, leaf.next)?;
        }
    }

    fn entries(&self, folder: u32) -> Result<Vec<Entry>> {
        let mut out = Vec::new();
        self.scan(folder, &mut |name, data| {
            out.extend(entry(&name, data)?);
            Ok(())
        })?;
        Ok(out)
    }

    /// The item of a folder with this name (without case where the volume has none).
    fn child(&self, folder: u32, part: &str) -> Result<Option<Found>> {
        let units = name::decompose(part);
        let tree = self.catalog_tree()?;
        if let Some(record) = self.get(&tree, &Key::Catalog(folder, &units))? {
            let data = record.get(data_at(&record)?..).ok_or(BAD)?;
            if entry(&units, data)?.is_some() {
                return Ok(Some(Found { name: node::key_name(&record)?, data: data.to_vec() }));
            }
        }
        // a name stored in another form than this driver would give it
        let mut found = None;
        self.scan(folder, &mut |name, data| {
            if found.is_none() && entry(&name, data)?.is_some() {
                let same = name::compare(self.case_fold, &name, &units).is_eq();
                if same || name::show(&name) == part {
                    found = Some(Found { name, data: data.to_vec() });
                }
            }
            Ok(())
        })?;
        Ok(found)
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
            let found = self.child(folder, part)?.ok_or("not found")?;
            let entry = entry(&found.name, &found.data)?.ok_or(BAD)?;
            folder = entry.id;
            if entry.folder {
                walk.enter(folder as u64)?;
            }
            current = Some(entry);
        }
        Ok(current)
    }

    /// All extents of a fork (`kind`: data or resource), the overflow ones from the extents tree.
    fn complete(&self, fork: &Fork, id: u32, kind: u8, extents_tree: &node::Tree) -> Result<Fork> {
        let mut fork = fork.clone();
        let mut records = 0;
        while fork.mapped() < fork.blocks {
            // the record for (this file, this fork, first block not yet mapped)
            let wanted = u32::try_from(fork.mapped()).map_err(|_| BAD)?;
            let record =
                self.get(extents_tree, &Key::Extent(kind, id, wanted))?.ok_or("damaged HFS+: missing extents")?;
            let more = record_extents(&record)?;
            records += 1;
            if more.is_empty() || records > 4096 {
                return Err("damaged HFS+: missing extents");
            }
            fork.extents.extend(more);
        }
        Ok(fork)
    }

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
        let extents_tree = self.extents_tree()?;
        let fork = self.complete(&entry.fork, entry.id, data::DATA, &extents_tree)?;
        let mut out = crate::mem::file_buffer(entry.size.min(max) as usize)?;
        self.read_fork(&fork, 0, &mut out)?;
        Ok(out)
    }
}

impl FileSystem for Hfs {
    fn case_sensitive(&self) -> bool {
        !self.case_fold
    }

    fn name(&self) -> &'static str {
        "HFS+"
    }

    fn space(&mut self) -> Option<Space> {
        let free = self.free_blocks().ok()?.min(self.total_blocks);
        Some(Space { block: self.block_size, total: self.total_blocks, free })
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

    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        self.change(|hfs| hfs.plan_write(path, data))
    }

    fn mkdir(&mut self, path: &str) -> Result<()> {
        self.change(|hfs| hfs.plan_mkdir(path))
    }

    fn remove(&mut self, path: &str) -> Result<()> {
        self.change(|hfs| hfs.plan_remove(path))
    }

    fn renames(&self) -> bool {
        self.writable
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<bool> {
        self.change(|hfs| hfs.plan_rename(from, to)).map(|()| true)
    }

    fn sync(&mut self) -> Result<()> {
        self.volume.flush()
    }
}

const UNCLEAN: &str = "HFS+ volume was not unmounted cleanly: boot macOS once and eject it";

impl Hfs {
    /// Before anything else of a journaled volume is looked at: replay what is pending (writing), or make sure that
    /// nothing is (reading a volume that was not unmounted cleanly).
    fn take_journal(&mut self, writing: bool) -> Result<()> {
        if writing {
            self.check_locks()?;
            self.check_size()?;
        }
        let mut journal = self.open_journal()?;
        if journal.pending() {
            if !writing {
                return Err("HFS+: the journal holds changes: mount with -w to replay them, or eject it in macOS");
            }
            self.journal_apart(&journal)?;
            self.replay(&mut journal)?;
            // the header is part of what a transaction changes
            let size = (self.block_size, self.total_blocks);
            self.volume.read(2, &mut self.header)?;
            if (be32(&self.header, 40)? as u64, be32(&self.header, 44)? as u64) != size {
                return Err(BAD);
            }
            self.catalog = Fork::read(&self.header, 272)?;
        }
        if writing {
            self.journal = Some(journal);
        }
        Ok(())
    }
}

/// Ok(None) means "this is not HFS+".
pub fn mount(volume: &Volume, writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
    if volume.sectors < 16 {
        return Ok(None);
    }
    let mut vh = alloc::vec![0u8; 512];
    volume.read(2, &mut vh)?;
    let signature = [vh[0], vh[1]];
    if signature != *b"H+" && signature != *b"HX" {
        return Ok(None);
    }
    let (attributes, block_size, total_blocks) = (be32(&vh, 4)?, be32(&vh, 40)? as u64, be32(&vh, 44)? as u64);
    if !(512..=1 << 20).contains(&block_size) || !block_size.is_power_of_two() || total_blocks == 0 {
        return Err("damaged HFS+ volume header");
    }
    let unclean = attributes & txn::UNMOUNTED == 0;
    let journaled = attributes & journal::JOURNALED != 0;
    // a journaled volume is whole once its journal is replayed, cleanly unmounted or not
    if unclean && !journaled || attributes & 0x800 != 0 {
        return Err(UNCLEAN);
    }
    let catalog = Fork::read(&vh, 272)?;
    let mut hfs = Hfs {
        volume: volume.clone(),
        block_size,
        total_blocks,
        case_fold: true,
        header: vh,
        catalog,
        bitmap: Fork::default(),
        reserved: Vec::new(),
        writable: false,
        failed: false,
        overlay: BTreeMap::new(),
        journal: None,
    };
    if journaled && (writable || unclean) {
        hfs.take_journal(writable)?;
    }
    // a fragmented catalog continues in the extents tree
    let extents_tree = hfs.extents_tree()?;
    hfs.catalog = hfs.complete(&hfs.catalog, CATALOG_ID, data::DATA, &extents_tree)?;
    // HFSX says in the tree header whether names are compared by their bytes
    let mut compare = [0u8];
    hfs.read_fork(&hfs.catalog, 14 + 37, &mut compare)?;
    hfs.case_fold = signature == *b"H+" || compare[0] != 0xBC;
    if hfs.entries(ROOT).is_err() {
        return Err("damaged HFS+: no root folder");
    }
    if writable {
        hfs.check_writable()?;
        hfs.init_journal()?;
        hfs.writable = true;
    }
    Ok(Some(Box::new(hfs)))
}
