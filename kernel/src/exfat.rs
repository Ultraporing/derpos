//! exFAT, after Microsoft's specification. Read-only unless asked.
//!
//! The volume is marked dirty while an operation is changing it. If one fails
//! half way, the mark stays and further writes are refused.

use crate::block::Result;
use crate::fs::{DirEntry, FileSystem, Kind};
use crate::part::Volume;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

fn max_file() -> u64 {
    crate::mem::file_limit()
}
const MAX_DIR: u64 = 32 * 1024 * 1024;
const MAX_BITMAP: u64 = 32 * 1024 * 1024;
const END_OF_CHAIN: u32 = 0xFFFF_FFFF;

const BITMAP: u8 = 0x81;
const UPCASE: u8 = 0x82;
const FILE: u8 = 0x85;
const STREAM: u8 = 0xC0;
const NAME: u8 = 0xC1;
const VENDOR_ALLOCATION: u8 = 0xE1;

const READ_ONLY: u16 = 0x01;
const DIRECTORY: u16 = 0x10;
const ARCHIVE: u16 = 0x20;

const ALLOCATION_POSSIBLE: u8 = 0x01;
const NO_FAT_CHAIN: u8 = 0x02;

const VOLUME_DIRTY: u16 = 0x02;
const CLEAR_TO_ZERO: u16 = 0x08;

fn rd16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn rd32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn rd64(b: &[u8], at: usize) -> u64 {
    rd32(b, at) as u64 | (rd32(b, at + 4) as u64) << 32
}

fn wr16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

fn wr32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn wr64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

/// Checksum of a directory entry set; bytes 2 and 3 hold the result.
fn set_checksum(set: &[u8]) -> u16 {
    set.iter()
        .enumerate()
        .filter(|&(i, _)| i != 2 && i != 3)
        .fold(0u16, |sum, (_, &b)| sum.rotate_right(1).wrapping_add(b as u16))
}

fn checksum32(sum: u32, b: u8) -> u32 {
    sum.rotate_right(1).wrapping_add(b as u32)
}

/// A file or directory: what its stream extension entry says.
#[derive(Clone, Copy)]
struct Stream {
    first: u32,
    length: u64,
    valid: u64,
    contiguous: bool,
}

struct Entry {
    name: Vec<u16>,
    attributes: u16,
    stream: Stream,
    /// Index of the primary entry in its directory.
    slot: usize,
    /// Entries in the set, including the primary.
    count: usize,
    vendor_allocation: bool,
}

/// A directory held in memory.
struct Dir {
    data: Vec<u8>,
    clusters: Vec<u32>,
    contiguous: bool,
    /// Where this directory's own entry set is; None for the root.
    owner: Option<Owner>,
}

/// Location of an entry set on disk.
struct Owner {
    parent_clusters: Vec<u32>,
    slot: usize,
    set: Vec<u8>,
}

/// A place for a new entry set, possibly after growing the directory.
struct Space {
    slot: usize,
    grow: usize,
}

struct ExFat {
    volume: Volume,
    writable: bool,
    failed: bool,
    dirty: bool,
    /// All in 512-byte sectors, relative to the volume.
    fat_start: u64,
    heap_start: u64,
    cluster_sectors: u32,
    clusters: u32,
    root: u32,
    upcase: Vec<u16>,
    /// Only loaded for writable mounts.
    bitmap: Vec<u8>,
    bitmap_clusters: Vec<u32>,
    /// Clusters of the bitmap, up-case table and root: never freed.
    system: Vec<u32>,
    free: u32,
    fat_cache: Option<(u64, [u8; 512])>,
}

impl ExFat {
    fn cluster_bytes(&self) -> usize {
        self.cluster_sectors as usize * 512
    }

    fn valid(&self, c: u32) -> bool {
        c >= 2 && c - 2 < self.clusters
    }

    fn cluster_sector(&self, c: u32) -> u64 {
        self.heap_start + (c - 2) as u64 * self.cluster_sectors as u64
    }

    fn put(&self, lba: u64, data: &[u8]) -> Result<()> {
        if !self.writable {
            return Err("write refused");
        }
        self.volume.write(lba, data)
    }

    // ---- FAT and cluster chains ----

    fn fat_get(&mut self, c: u32) -> Result<u32> {
        if !self.valid(c) {
            return Err("damaged cluster chain");
        }
        let lba = self.fat_start + c as u64 / 128;
        let sector = match self.fat_cache {
            Some((cached, sector)) if cached == lba => sector,
            _ => {
                let mut sector = [0u8; 512];
                self.volume.read(lba, &mut sector)?;
                self.fat_cache = Some((lba, sector));
                sector
            }
        };
        Ok(rd32(&sector, (c % 128) as usize * 4))
    }

    /// Writes the FAT entries that chain `clusters` together.
    fn fat_link(&mut self, clusters: &[u32]) -> Result<()> {
        self.fat_cache = None;
        let mut sector = [0u8; 512];
        let mut loaded = None;
        for (i, &c) in clusters.iter().enumerate() {
            if !self.valid(c) {
                return Err("damaged cluster chain");
            }
            let lba = self.fat_start + c as u64 / 128;
            if loaded != Some(lba) {
                if let Some(old) = loaded {
                    self.put(old, &sector)?;
                }
                self.volume.read(lba, &mut sector)?;
                loaded = Some(lba);
            }
            wr32(&mut sector, (c % 128) as usize * 4, clusters.get(i + 1).copied().unwrap_or(END_OF_CHAIN));
        }
        if let Some(lba) = loaded {
            self.put(lba, &sector)?;
        }
        Ok(())
    }

    /// The first `count` clusters of an allocation.
    fn extent(&mut self, first: u32, count: u64, contiguous: bool) -> Result<Vec<u32>> {
        if count == 0 {
            return Ok(Vec::new());
        }
        if count > self.clusters as u64 || !self.valid(first) {
            return Err("damaged allocation");
        }
        let count = count as u32;
        if contiguous {
            if count > self.clusters - (first - 2) {
                return Err("damaged allocation");
            }
            return Ok((first..=first + (count - 1)).collect());
        }
        let mut out = Vec::new();
        let mut c = first;
        loop {
            if !self.valid(c) {
                return Err("damaged cluster chain");
            }
            out.push(c);
            if out.len() == count as usize {
                return Ok(out);
            }
            c = self.fat_get(c)?;
        }
    }

    /// A whole chain, for the structures that have no length (the root).
    fn whole_chain(&mut self, mut c: u32, limit: u64) -> Result<Vec<u32>> {
        let limit = limit.min(self.clusters as u64) as usize;
        let mut out = Vec::new();
        while c != END_OF_CHAIN {
            if !self.valid(c) || out.len() >= limit {
                return Err("damaged cluster chain");
            }
            out.push(c);
            c = self.fat_get(c)?;
        }
        Ok(out)
    }

    fn stream_clusters(&mut self, s: &Stream) -> Result<Vec<u32>> {
        self.extent(s.first, s.length.div_ceil(self.cluster_bytes() as u64), s.contiguous)
    }

    /// Reads `buf` (a multiple of 512 bytes) from the clusters, in runs.
    fn read_clusters(&self, clusters: &[u32], buf: &mut [u8]) -> Result<()> {
        let bytes = self.cluster_bytes();
        let (mut done, mut i) = (0, 0);
        while done < buf.len() {
            let first = *clusters.get(i).ok_or("damaged allocation")?;
            let mut run = 1;
            while run * bytes < buf.len() - done && clusters.get(i + run).is_some_and(|&c| c == first + run as u32) {
                run += 1;
            }
            let len = (run * bytes).min(buf.len() - done);
            self.volume.read(self.cluster_sector(first), &mut buf[done..done + len])?;
            done += len;
            i += run;
        }
        Ok(())
    }

    // ---- directories ----

    fn load_dir(&mut self, clusters: Vec<u32>, contiguous: bool, owner: Option<Owner>) -> Result<Dir> {
        let size = (clusters.len() as u64).saturating_mul(self.cluster_bytes() as u64);
        if size > MAX_DIR {
            return Err("directory too large");
        }
        let mut data = alloc::vec![0u8; size as usize];
        self.read_clusters(&clusters, &mut data)?;
        Ok(Dir { data, clusters, contiguous, owner })
    }

    fn root_dir(&mut self) -> Result<Dir> {
        let clusters = self.whole_chain(self.root, MAX_DIR / self.cluster_bytes() as u64)?;
        self.load_dir(clusters, false, None)
    }

    /// Parses the entry set starting at `slot`; None if it is not a sound one.
    fn parse_set(data: &[u8], slot: usize) -> Option<Entry> {
        let primary = data.get(slot * 32..slot * 32 + 32)?;
        if primary[0] != FILE {
            return None;
        }
        let count = primary[1] as usize + 1;
        let set = data.get(slot * 32..(slot + count) * 32)?;
        if count < 3 || set_checksum(set) != rd16(set, 2) {
            return None;
        }
        if set.chunks_exact(32).skip(1).any(|e| e[0] & 0xC0 != 0xC0) {
            return None;
        }
        let stream = &set[32..64];
        let length = stream[3] as usize;
        let names = length.div_ceil(15);
        if stream[0] != STREAM || length == 0 || 2 + names > count {
            return None;
        }
        let mut name = Vec::with_capacity(length);
        for e in set[64..].chunks_exact(32).take(names) {
            if e[0] != NAME {
                return None;
            }
            for i in 0..15 {
                if name.len() < length {
                    name.push(rd16(e, 2 + i * 2));
                }
            }
        }
        Some(Entry {
            name,
            attributes: rd16(set, 4),
            stream: Stream {
                first: rd32(stream, 20),
                length: rd64(stream, 24),
                valid: rd64(stream, 8),
                contiguous: stream[1] & NO_FAT_CHAIN != 0,
            },
            slot,
            count,
            vendor_allocation: set.chunks_exact(32).any(|e| e[0] == VENDOR_ALLOCATION),
        })
    }

    fn entries(dir: &Dir) -> Vec<Entry> {
        let mut out = Vec::new();
        let mut slot = 0;
        while slot < dir.data.len() / 32 && dir.data[slot * 32] != 0 {
            match Self::parse_set(&dir.data, slot) {
                Some(e) => {
                    slot += e.count;
                    out.push(e);
                }
                None => slot += 1,
            }
        }
        out
    }

    fn up(&self, u: u16) -> u16 {
        self.upcase[u as usize]
    }

    fn find(&self, dir: &Dir, name: &str) -> Option<Entry> {
        let wanted: Vec<u16> = name.encode_utf16().map(|u| self.up(u)).collect();
        Self::entries(dir)
            .into_iter()
            .find(|e| e.name.len() == wanted.len() && e.name.iter().zip(&wanted).all(|(&a, &b)| self.up(a) == b))
    }

    fn open_dir(&mut self, parent: &Dir, e: &Entry) -> Result<Dir> {
        if e.attributes & DIRECTORY == 0 {
            return Err("not a directory");
        }
        if e.stream.length % self.cluster_bytes() as u64 != 0 || e.stream.length > MAX_DIR {
            return Err("damaged directory");
        }
        let clusters = self.stream_clusters(&e.stream)?;
        let owner = Owner {
            parent_clusters: parent.clusters.clone(),
            slot: e.slot,
            set: parent.data[e.slot * 32..(e.slot + e.count) * 32].to_vec(),
        };
        self.load_dir(clusters, e.stream.contiguous, Some(owner))
    }

    /// The directory named by `path`.
    fn directory(&mut self, path: &str) -> Result<Dir> {
        let mut dir = self.root_dir()?;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            let e = self.find(&dir, part).ok_or("not found")?;
            dir = self.open_dir(&dir, &e)?;
        }
        Ok(dir)
    }

    /// The directory holding `path`, and the last name in it.
    fn parent<'a>(&mut self, path: &'a str) -> Result<(Dir, &'a str)> {
        let (parent, leaf) = path.rsplit_once('/').ok_or("invalid path")?;
        if leaf.is_empty() {
            return Err("invalid path");
        }
        Ok((self.directory(parent)?, leaf))
    }

    // ---- writing ----

    fn writable_check(&self) -> Result<()> {
        if !self.writable {
            return Err("read-only (use: mount <volume> -w)");
        }
        if self.failed {
            return Err("an earlier write failed: check the volume before writing again");
        }
        Ok(())
    }

    fn set_volume_state(&mut self, dirty: bool) -> Result<()> {
        let mut s = [0u8; 512];
        self.volume.read(0, &mut s)?;
        let flags = rd16(&s, 106) & !(VOLUME_DIRTY | CLEAR_TO_ZERO);
        wr16(&mut s, 106, if dirty { flags | VOLUME_DIRTY } else { flags });
        if !dirty {
            s[112] = ((self.clusters - self.free) as u64 * 100 / self.clusters as u64) as u8;
        }
        self.put(0, &s)?;
        self.volume.flush()
    }

    /// Must be called before the first change of an operation.
    fn begin(&mut self) -> Result<()> {
        self.dirty = true;
        self.set_volume_state(true)
    }

    /// Ends an operation: clean again only if everything in it worked.
    fn finish(&mut self, result: Result<()>) -> Result<()> {
        if !self.dirty {
            return result;
        }
        let result = result.and_then(|()| self.volume.flush()).and_then(|()| self.set_volume_state(false));
        match result {
            Ok(()) => self.dirty = false,
            Err(_) => self.failed = true,
        }
        result
    }

    fn used(&self, c: u32) -> bool {
        let bit = (c - 2) as usize;
        self.bitmap[bit / 8] & 1 << (bit % 8) != 0
    }

    /// Changes the bitmap bits of `clusters` and writes the touched sectors.
    fn mark(&mut self, clusters: &[u32], used: bool) -> Result<()> {
        let mut sectors = Vec::new();
        for &c in clusters {
            if !self.valid(c) {
                return Err("damaged allocation");
            }
            if self.used(c) != used {
                let bit = (c - 2) as usize;
                self.bitmap[bit / 8] ^= 1 << (bit % 8);
                self.free = if used { self.free - 1 } else { self.free + 1 };
                if sectors.last() != Some(&(bit / 4096)) {
                    sectors.push(bit / 4096);
                }
            }
        }
        sectors.sort_unstable();
        sectors.dedup();
        for n in sectors {
            let per = self.cluster_sectors as usize;
            let c = *self.bitmap_clusters.get(n / per).ok_or("damaged allocation bitmap")?;
            let mut s = [0u8; 512];
            self.volume.read(self.cluster_sector(c) + (n % per) as u64, &mut s)?;
            let from = n * 512;
            let len = (self.bitmap.len() - from).min(512);
            s[..len].copy_from_slice(&self.bitmap[from..from + len]);
            self.put(self.cluster_sector(c) + (n % per) as u64, &s)?;
        }
        Ok(())
    }

    /// Picks `count` free clusters, as one run if there is one. Changes nothing.
    fn pick(&self, count: usize) -> Result<(Vec<u32>, bool)> {
        if count > self.free as usize {
            return Err("disk full");
        }
        if count == 0 {
            return Ok((Vec::new(), false));
        }
        let mut run = 0;
        for c in 2..self.clusters + 2 {
            run = if self.used(c) { 0 } else { run + 1 };
            if run == count {
                return Ok(((c - (count as u32 - 1)..=c).collect(), true));
            }
        }
        let scattered: Vec<u32> = (2..self.clusters + 2).filter(|&c| !self.used(c)).take(count).collect();
        if scattered.len() != count {
            return Err("disk full");
        }
        Ok((scattered, false))
    }

    /// The clusters an existing file or directory occupies, checked before
    /// anything is changed so that damage cannot free the wrong ones.
    fn owned(&mut self, s: &Stream) -> Result<Vec<u32>> {
        if s.length == 0 {
            return Ok(Vec::new());
        }
        let clusters = self.stream_clusters(s)?;
        if clusters.iter().any(|&c| !self.used(c) || self.system.contains(&c)) {
            return Err("damaged allocation: check the volume");
        }
        Ok(clusters)
    }

    /// Writes `bytes` at entry `slot` of the directory in `clusters`.
    fn put_entries(&self, clusters: &[u32], slot: usize, bytes: &[u8]) -> Result<()> {
        let per = self.cluster_bytes();
        let mut offset = slot * 32;
        let mut rest = bytes;
        while !rest.is_empty() {
            let c = *clusters.get(offset / per).ok_or("damaged directory")?;
            let lba = self.cluster_sector(c) + (offset % per / 512) as u64;
            let at = offset % 512;
            let len = rest.len().min(512 - at);
            let mut s = [0u8; 512];
            self.volume.read(lba, &mut s)?;
            s[at..at + len].copy_from_slice(&rest[..len]);
            self.put(lba, &s)?;
            offset += len;
            rest = &rest[len..];
        }
        Ok(())
    }

    /// Finds room for `count` entries without changing anything.
    fn find_space(&self, dir: &Dir, count: usize) -> Result<Space> {
        let total = dir.data.len() / 32;
        let (mut run, mut ended) = (0, false);
        for slot in 0..total {
            let kind = dir.data[slot * 32];
            ended |= kind == 0;
            run = if ended || kind & 0x80 == 0 { run + 1 } else { 0 };
            if run == count {
                return Ok(Space { slot: slot + 1 - count, grow: 0 });
            }
        }
        let per = self.cluster_bytes() / 32;
        let grow = (count - run).div_ceil(per);
        if (dir.clusters.len() + grow) as u64 * self.cluster_bytes() as u64 > MAX_DIR {
            return Err("directory full");
        }
        Ok(Space { slot: total - run, grow })
    }

    /// Appends `grow` zeroed clusters to a directory.
    fn grow_dir(&mut self, dir: &mut Dir, grow: usize) -> Result<()> {
        // Prefer the clusters right behind a contiguous directory.
        let next = dir.clusters.last().map(|&c| c + 1);
        let behind: Vec<u32> = match next {
            Some(n) => (n..n.saturating_add(grow as u32)).take_while(|&c| self.valid(c) && !self.used(c)).collect(),
            None => Vec::new(),
        };
        let new = if behind.len() == grow { behind } else { self.pick(grow)?.0 };
        let zero = alloc::vec![0u8; self.cluster_bytes()];
        for &c in &new {
            self.put(self.cluster_sector(c), &zero)?;
        }
        self.mark(&new, true)?;
        let mut all = dir.clusters.clone();
        all.extend_from_slice(&new);
        let run = all.windows(2).all(|w| w[0] + 1 == w[1]);
        let old = dir.clusters.len();
        let contiguous = dir.owner.is_some() && run && (dir.contiguous || old == 0);
        if !contiguous {
            // A contiguous directory has no FAT entries yet: write them all.
            let from = if dir.contiguous || old == 0 { 0 } else { old - 1 };
            self.fat_link(&all[from..])?;
        }
        dir.clusters = all;
        dir.contiguous = contiguous;
        dir.data.resize(dir.clusters.len() * self.cluster_bytes(), 0);
        let length = dir.data.len() as u64;
        if let Some(owner) = &mut dir.owner {
            let first = dir.clusters[0];
            Self::set_stream(&mut owner.set, first, length, contiguous);
            self.put_entries(&owner.parent_clusters, owner.slot, &owner.set)?;
        }
        Ok(())
    }

    /// Updates the allocation in an entry set and redoes its checksum.
    fn set_stream(set: &mut [u8], first: u32, length: u64, contiguous: bool) {
        let flags = ALLOCATION_POSSIBLE | if contiguous && length != 0 { NO_FAT_CHAIN } else { 0 };
        set[33] = flags;
        wr64(set, 32 + 8, length);
        wr32(set, 32 + 20, if length != 0 { first } else { 0 });
        wr64(set, 32 + 24, length);
        let sum = set_checksum(set);
        wr16(set, 2, sum);
    }

    fn new_name(&self, name: &str) -> Result<Vec<u16>> {
        if name == "." || name == ".." || name.ends_with(' ') || name.ends_with('.') {
            return Err("invalid name");
        }
        if name.chars().any(|c| c < ' ' || "\"*/:<>?\\|".contains(c)) {
            return Err("invalid character in name");
        }
        let units: Vec<u16> = name.encode_utf16().collect();
        if units.is_empty() || units.len() > 255 {
            return Err("invalid name length");
        }
        Ok(units)
    }

    /// A complete entry set, except for the allocation (see `set_stream`).
    fn new_set(&self, name: &[u16], attributes: u16) -> Vec<u8> {
        let count = 2 + name.len().div_ceil(15);
        let mut set = alloc::vec![0u8; count * 32];
        set[0] = FILE;
        set[1] = (count - 1) as u8;
        wr16(&mut set, 4, attributes);
        for at in [8, 12, 16] {
            wr32(&mut set, at, crate::clock::dos_stamp());
        }
        set[32] = STREAM;
        set[35] = name.len() as u8;
        let hash = name
            .iter()
            .flat_map(|&u| self.up(u).to_le_bytes())
            .fold(0u16, |h, b| h.rotate_right(1).wrapping_add(b as u16));
        wr16(&mut set, 36, hash);
        for (i, chunk) in name.chunks(15).enumerate() {
            let e = &mut set[(2 + i) * 32..(3 + i) * 32];
            e[0] = NAME;
            for (k, &u) in chunk.iter().enumerate() {
                wr16(e, 2 + k * 2, u);
            }
        }
        set
    }

    /// Writes data into the picked clusters and marks them used.
    fn store(&mut self, clusters: &[u32], contiguous: bool, data: &[u8]) -> Result<()> {
        for (&c, chunk) in clusters.iter().zip(data.chunks(self.cluster_bytes())) {
            let whole = chunk.len() / 512 * 512;
            if whole != 0 {
                self.put(self.cluster_sector(c), &chunk[..whole])?;
            }
            if whole != chunk.len() {
                let mut s = [0u8; 512];
                s[..chunk.len() - whole].copy_from_slice(&chunk[whole..]);
                self.put(self.cluster_sector(c) + (whole / 512) as u64, &s)?;
            }
        }
        if !contiguous {
            self.fat_link(clusters)?;
        }
        self.mark(clusters, true)
    }

    /// Creates a new file or directory in `dir`, which must not have `name`.
    fn create(&mut self, mut dir: Dir, name: &str, attributes: u16, data: &[u8]) -> Result<()> {
        let name = self.new_name(name)?;
        let mut set = self.new_set(&name, attributes);
        let space = self.find_space(&dir, set.len() / 32)?;
        let need = data.len().div_ceil(self.cluster_bytes());
        if need as u64 + space.grow as u64 > self.free as u64 {
            return Err("disk full");
        }
        self.begin()?;
        if space.grow != 0 {
            self.grow_dir(&mut dir, space.grow)?;
        }
        let (clusters, contiguous) = self.pick(need)?;
        self.store(&clusters, contiguous, data)?;
        Self::set_stream(&mut set, clusters.first().copied().unwrap_or(0), data.len() as u64, contiguous);
        // Data and allocation reach the disk before the entry naming them.
        self.volume.flush()?;
        self.put_entries(&dir.clusters, space.slot, &set)
    }

    fn replace(&mut self, dir: Dir, e: Entry, data: &[u8]) -> Result<()> {
        if e.attributes & (DIRECTORY | READ_ONLY) != 0 {
            return Err("is a directory or write protected");
        }
        let old = self.owned(&e.stream)?;
        let (clusters, contiguous) = self.pick(data.len().div_ceil(self.cluster_bytes()))?;
        let mut set = dir.data[e.slot * 32..(e.slot + e.count) * 32].to_vec();
        self.begin()?;
        // New data first, then the entry, then release the old clusters.
        self.store(&clusters, contiguous, data)?;
        wr16(&mut set, 4, e.attributes | ARCHIVE);
        wr32(&mut set, 12, crate::clock::dos_stamp());
        set[21] = 0;
        set[23] = 0;
        Self::set_stream(&mut set, clusters.first().copied().unwrap_or(0), data.len() as u64, contiguous);
        self.volume.flush()?;
        self.put_entries(&dir.clusters, e.slot, &set)?;
        self.volume.flush()?;
        self.mark(&old, false)
    }

    // ---- positional access ----

    /// The cluster after `c` in a file's allocation.
    fn step(&mut self, c: u32, contiguous: bool) -> Result<u32> {
        let next = if contiguous { c.wrapping_add(1) } else { self.fat_get(c)? };
        if self.valid(next) { Ok(next) } else { Err("damaged cluster chain") }
    }

    /// Cluster number `idx` of a file's allocation.
    fn nth(&mut self, s: &Stream, idx: u64) -> Result<u32> {
        if !self.valid(s.first) || idx >= self.clusters as u64 {
            return Err("damaged allocation");
        }
        if s.contiguous {
            let c = s.first as u64 + idx;
            return if c < self.clusters as u64 + 2 { Ok(c as u32) } else { Err("damaged allocation") };
        }
        let mut c = s.first;
        for _ in 0..idx {
            c = self.step(c, false)?;
        }
        Ok(c)
    }

    /// Reads `out` from byte `a` of cluster `c`.
    fn read_seg(&self, c: u32, a: usize, out: &mut [u8]) -> Result<()> {
        let lba = self.cluster_sector(c) + (a / 512) as u64;
        if a % 512 == 0 && out.len() % 512 == 0 {
            return self.volume.read(lba, out);
        }
        let mut buf = alloc::vec![0u8; (a % 512 + out.len()).div_ceil(512) * 512];
        self.volume.read(lba, &mut buf)?;
        out.copy_from_slice(&buf[a % 512..a % 512 + out.len()]);
        Ok(())
    }

    /// Writes file bytes `pos..pos + l` into cluster `c` at byte `a`. They come from `data`, which starts at
    /// file offset `offset`; everything outside of it is zero. `old`: the cluster already holds file data
    /// around the segment, which must stay.
    fn write_seg(&self, c: u32, a: usize, l: usize, pos: u64, offset: u64, data: &[u8], old: bool) -> Result<()> {
        let lba = self.cluster_sector(c) + (a / 512) as u64;
        let inside = pos >= offset && pos + l as u64 <= offset + data.len() as u64;
        if a % 512 == 0 && l % 512 == 0 && inside {
            let from = (pos - offset) as usize;
            return self.put(lba, &data[from..from + l]);
        }
        let base = a % 512;
        let mut buf = alloc::vec![0u8; (base + l).div_ceil(512) * 512];
        if old {
            if base != 0 {
                self.volume.read(lba, &mut buf[..512])?;
            }
            if (base + l) % 512 != 0 {
                let last = buf.len() - 512;
                self.volume.read(lba + (last / 512) as u64, &mut buf[last..])?;
            }
        }
        let dst = &mut buf[base..base + l];
        dst.fill(0);
        let (lo, hi) = (pos.max(offset), (pos + l as u64).min(offset + data.len() as u64));
        if lo < hi {
            dst[(lo - pos) as usize..(hi - pos) as usize]
                .copy_from_slice(&data[(lo - offset) as usize..(hi - offset) as usize]);
        }
        self.put(lba, &buf)
    }

    /// The directory and entry of a file (not a directory) for reading.
    fn locate(&mut self, path: &str) -> Result<(Dir, Entry)> {
        if path.split('/').all(str::is_empty) {
            return Err("is a directory");
        }
        let (dir, leaf) = self.parent(path)?;
        let e = self.find(&dir, leaf).ok_or("not found")?;
        if e.attributes & DIRECTORY != 0 {
            return Err("is a directory");
        }
        Ok((dir, e))
    }

    /// Stores the new length (and the valid length, at most `valid`) of an entry set after a change.
    fn commit_set(
        &mut self,
        dir: &Dir,
        e: &Entry,
        first: u32,
        length: u64,
        valid: u64,
        contiguous: bool,
    ) -> Result<()> {
        let mut set = dir.data[e.slot * 32..(e.slot + e.count) * 32].to_vec();
        wr16(&mut set, 4, e.attributes | ARCHIVE);
        wr32(&mut set, 12, crate::clock::dos_stamp());
        set[21] = 0;
        set[23] = 0;
        Self::set_stream(&mut set, first, length, contiguous);
        if valid != length {
            wr64(&mut set, 32 + 8, valid);
            let sum = set_checksum(&set);
            wr16(&mut set, 2, sum);
        }
        self.volume.flush()?;
        self.put_entries(&dir.clusters, e.slot, &set)
    }

    /// Writes `data` at `offset`, growing the file if needed; the gap is filled with zeros. A change that
    /// touches only existing data leaves the entry (and the dirty flag) alone.
    fn write_core(&mut self, dir: &Dir, e: &Entry, offset: u64, data: &[u8]) -> Result<()> {
        let s = e.stream;
        let cb = self.cluster_bytes() as u64;
        if s.valid > s.length {
            return Err("damaged file entry");
        }
        let end = offset.checked_add(data.len() as u64).ok_or("file too large")?;
        let new_len = end.max(s.length);
        let (old_n, new_n) = (s.length.div_ceil(cb), new_len.div_ceil(cb));
        if new_n > self.clusters as u64 {
            return Err("disk full");
        }
        let in_place = new_len == s.length && s.valid == s.length;
        // Bytes from the valid length on read as zero, so they have to be zeros before they count as valid.
        let from = offset.min(s.valid);
        let to = if s.valid < s.length { new_len } else { end };
        if from >= to && in_place {
            return Ok(());
        }
        let grow = (new_n - old_n) as usize;
        let (mut new, mut contiguous, mut last) = (Vec::new(), s.contiguous, 0);
        if grow > 0 {
            if old_n == 0 {
                (new, contiguous) = self.pick(grow)?;
            } else {
                last = self.nth(&s, old_n - 1)?;
                let behind: Vec<u32> = (last.saturating_add(1)..last.saturating_add(1 + grow as u32))
                    .take_while(|&c| self.valid(c) && !self.used(c))
                    .collect();
                if behind.len() == grow {
                    new = behind;
                } else {
                    new = self.pick(grow)?.0;
                    contiguous = false;
                }
            }
        }
        if !in_place {
            self.begin()?;
        }
        if from < to {
            let (mut idx, mut pos) = (from / cb, from);
            let mut c = if idx < old_n { self.nth(&s, idx)? } else { new[(idx - old_n) as usize] };
            loop {
                let start = idx * cb;
                let l = (to - pos).min(start + cb - pos);
                self.write_seg(c, (pos - start) as usize, l as usize, pos, offset, data, idx < old_n)?;
                pos += l;
                if pos >= to {
                    break;
                }
                idx += 1;
                c = if idx < old_n { self.step(c, s.contiguous)? } else { new[(idx - old_n) as usize] };
            }
        }
        if in_place {
            return Ok(());
        }
        if grow > 0 {
            if !contiguous {
                let mut links = Vec::new();
                if old_n > 0 {
                    if s.contiguous {
                        links.extend(s.first..s.first + old_n as u32);
                    } else {
                        links.push(last);
                    }
                }
                links.extend_from_slice(&new);
                self.fat_link(&links)?;
            }
            self.mark(&new, true)?;
        }
        let first = if old_n == 0 { new.first().copied().unwrap_or(0) } else { s.first };
        self.commit_set(dir, e, first, new_len, new_len, contiguous)
    }

    /// Cuts the file to `len` bytes (less than its length) and frees the clusters behind.
    fn shrink(&mut self, dir: &Dir, e: &Entry, len: u64) -> Result<()> {
        let s = e.stream;
        if s.valid > s.length {
            return Err("damaged file entry");
        }
        let old = self.owned(&s)?;
        let keep = len.div_ceil(self.cluster_bytes() as u64) as usize;
        self.begin()?;
        self.commit_set(dir, e, if keep == 0 { 0 } else { s.first }, len, s.valid.min(len), s.contiguous)?;
        self.volume.flush()?;
        if keep > 0 && !s.contiguous {
            self.fat_link(&old[keep - 1..keep])?;
        }
        self.mark(&old[keep..], false)
    }

    fn delete(&mut self, path: &str) -> Result<()> {
        if path.split('/').all(str::is_empty) {
            return Err("cannot remove the root directory");
        }
        let (dir, leaf) = self.parent(path)?;
        let e = self.find(&dir, leaf).ok_or("not found")?;
        if e.attributes & READ_ONLY != 0 {
            return Err("write protected");
        }
        if e.vendor_allocation {
            return Err("has vendor data: not removed");
        }
        if e.attributes & DIRECTORY != 0 {
            let inside = self.open_dir(&dir, &e)?;
            if inside.data.chunks_exact(32).take_while(|i| i[0] != 0).any(|i| i[0] & 0x80 != 0) {
                return Err("directory not empty");
            }
        }
        let old = self.owned(&e.stream)?;
        let mut set = dir.data[e.slot * 32..(e.slot + e.count) * 32].to_vec();
        for entry in set.chunks_exact_mut(32) {
            entry[0] &= 0x7F;
        }
        self.begin()?;
        self.put_entries(&dir.clusters, e.slot, &set)?;
        self.volume.flush()?;
        self.mark(&old, false)
    }
}

impl FileSystem for ExFat {
    fn name(&self) -> &'static str {
        "exFAT"
    }

    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let dir = self.directory(path)?;
        Ok(Self::entries(&dir)
            .into_iter()
            .map(|e| {
                let directory = e.attributes & DIRECTORY != 0;
                DirEntry {
                    name: String::from_utf16_lossy(&e.name),
                    kind: if directory { Kind::Directory } else { Kind::File },
                    size: if directory { 0 } else { e.stream.length },
                }
            })
            .collect())
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        if path.split('/').all(str::is_empty) {
            return Err("is a directory");
        }
        let (dir, leaf) = self.parent(path)?;
        let e = self.find(&dir, leaf).ok_or("not found")?;
        if e.attributes & DIRECTORY != 0 {
            return Err("is a directory");
        }
        let s = e.stream;
        if s.length > max_file() {
            return Err("file too large");
        }
        if s.valid > s.length {
            return Err("damaged file entry");
        }
        // Everything past the valid data length reads as zero.
        let valid = s.valid as usize;
        let mut data = alloc::vec![0u8; valid.div_ceil(512) * 512];
        if valid != 0 {
            let clusters = self.extent(s.first, s.valid.div_ceil(self.cluster_bytes() as u64), s.contiguous)?;
            self.read_clusters(&clusters, &mut data)?;
        }
        data.truncate(valid);
        data.resize(s.length as usize, 0);
        Ok(data)
    }

    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        self.writable_check()?;
        let (dir, leaf) = self.parent(path)?;
        let result = match self.find(&dir, leaf) {
            Some(e) => self.replace(dir, e, data),
            None => self.create(dir, leaf, ARCHIVE, data),
        };
        self.finish(result)
    }

    fn stat(&mut self, path: &str) -> Result<DirEntry> {
        if path.split('/').all(str::is_empty) {
            return Ok(DirEntry { name: String::from("/"), kind: Kind::Directory, size: 0 });
        }
        let (dir, leaf) = self.parent(path)?;
        let e = self.find(&dir, leaf).ok_or("not found")?;
        let directory = e.attributes & DIRECTORY != 0;
        Ok(DirEntry {
            name: String::from_utf16_lossy(&e.name),
            kind: if directory { Kind::Directory } else { Kind::File },
            size: if directory { 0 } else { e.stream.length },
        })
    }

    fn ranges(&self) -> bool {
        true
    }

    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize> {
        let (_, e) = self.locate(path)?;
        let s = e.stream;
        if s.valid > s.length {
            return Err("damaged file entry");
        }
        if offset >= s.length || out.is_empty() {
            return Ok(0);
        }
        let n = out.len().min((s.length - offset) as usize);
        // Past the valid data length the file reads as zero.
        let disk = if offset < s.valid { n.min((s.valid - offset) as usize) } else { 0 };
        out[disk..n].fill(0);
        if disk == 0 {
            return Ok(n);
        }
        let cb = self.cluster_bytes();
        let mut c = self.nth(&s, offset / cb as u64)?;
        let (mut a, mut done) = ((offset % cb as u64) as usize, 0);
        while done < disk {
            // Clusters that follow each other are read in one go.
            let (mut last, mut avail, mut next) = (c, cb - a, 0);
            while done + avail < disk {
                next = self.step(last, s.contiguous)?;
                if next != last + 1 {
                    break;
                }
                (last, avail) = (next, avail + cb);
            }
            let len = avail.min(disk - done);
            self.read_seg(c, a, &mut out[done..done + len])?;
            done += len;
            (c, a) = (next, 0);
        }
        Ok(n)
    }

    fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<()> {
        self.writable_check()?;
        let (dir, e) = self.locate(path)?;
        if e.attributes & READ_ONLY != 0 {
            return Err("is a directory or write protected");
        }
        let result = self.write_core(&dir, &e, offset, data);
        self.finish(result)
    }

    fn set_len(&mut self, path: &str, len: u64) -> Result<()> {
        self.writable_check()?;
        let (dir, e) = self.locate(path)?;
        if e.attributes & READ_ONLY != 0 {
            return Err("is a directory or write protected");
        }
        let result = match len.cmp(&e.stream.length) {
            core::cmp::Ordering::Equal => return Ok(()),
            core::cmp::Ordering::Greater => self.write_core(&dir, &e, len, &[]),
            core::cmp::Ordering::Less => self.shrink(&dir, &e, len),
        };
        self.finish(result)
    }

    fn mkdir(&mut self, path: &str) -> Result<()> {
        self.writable_check()?;
        let (dir, leaf) = self.parent(path)?;
        if self.find(&dir, leaf).is_some() {
            return Err("already exists");
        }
        // A new directory is one zeroed cluster.
        let zero = alloc::vec![0u8; self.cluster_bytes()];
        let result = self.create(dir, leaf, DIRECTORY, &zero);
        self.finish(result)
    }

    fn remove(&mut self, path: &str) -> Result<()> {
        self.writable_check()?;
        let result = self.delete(path);
        self.finish(result)
    }

    fn sync(&mut self) -> Result<()> {
        // Every operation leaves the volume clean by itself.
        if self.writable { self.volume.flush() } else { Ok(()) }
    }
}

/// Is the checksum of the main boot region (sectors 0 to 10) right?
fn boot_checksum_ok(volume: &Volume, scale: u64) -> Result<bool> {
    let mut s = [0u8; 512];
    let mut sum = 0u32;
    for lba in 0..11 * scale {
        volume.read(lba, &mut s)?;
        for (i, &b) in s.iter().enumerate() {
            if lba != 0 || !matches!(i, 106 | 107 | 112) {
                sum = checksum32(sum, b);
            }
        }
    }
    for lba in 11 * scale..12 * scale {
        volume.read(lba, &mut s)?;
        if s.chunks_exact(4).any(|w| rd32(w, 0) != sum) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Expands the compressed form: FFFF, n stands for n identity mappings.
fn expand_upcase(raw: &[u8]) -> Vec<u16> {
    let mut table: Vec<u16> = (0..=u16::MAX).collect();
    let mut units = raw.chunks_exact(2).map(|b| rd16(b, 0));
    let mut at = 0usize;
    while at < table.len() {
        match units.next() {
            Some(0xFFFF) => at += units.next().map_or(1, |n| n as usize),
            Some(u) => {
                table[at] = u;
                at += 1;
            }
            None => break,
        }
    }
    table
}

/// Ok(None) means "this is not exFAT".
pub fn mount(volume: &Volume, writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
    let mut s = [0u8; 512];
    volume.read(0, &mut s)?;
    if &s[3..11] != b"EXFAT   " {
        return Ok(None);
    }
    let length = rd64(&s, 72);
    let (fat_offset, fat_length) = (rd32(&s, 80) as u64, rd32(&s, 84) as u64);
    let (heap_offset, clusters, root) = (rd32(&s, 88) as u64, rd32(&s, 92), rd32(&s, 96));
    let (flags, sector_shift, cluster_shift, fats) = (rd16(&s, 106), s[108] as u32, s[109] as u32, s[110] as u64);
    if s[510..] != [0x55, 0xAA]
        || s[11..64].iter().any(|&b| b != 0)
        || s[105] != 1
        || !(9..=12).contains(&sector_shift)
        || cluster_shift > 25 - sector_shift
        || !(1..=2).contains(&fats)
    {
        return Err("damaged or unsupported exFAT volume");
    }
    let scale = 1u64 << (sector_shift - 9);
    let per_cluster = 1u64 << cluster_shift;
    if length.checked_mul(scale).is_none_or(|n| n > volume.sectors)
        || fat_offset < 24
        || heap_offset < fat_offset + fats * fat_length
        || clusters == 0
        || clusters > 0xFFFF_FFF5
        || heap_offset + clusters as u64 * per_cluster > length
        || fat_length * (128 * scale) < clusters as u64 + 2
    {
        return Err("damaged exFAT volume");
    }
    let active = if fats == 2 { (flags & 1) as u64 } else { 0 };
    let mut fs = ExFat {
        volume: volume.clone(),
        writable: false,
        failed: false,
        dirty: false,
        fat_start: (fat_offset + active * fat_length) * scale,
        heap_start: heap_offset * scale,
        cluster_sectors: (per_cluster * scale) as u32,
        clusters,
        root,
        upcase: Vec::new(),
        bitmap: Vec::new(),
        bitmap_clusters: Vec::new(),
        system: Vec::new(),
        free: 0,
        fat_cache: None,
    };

    // The bitmap and the up-case table are described in the root directory.
    let root_dir = fs.root_dir()?;
    let (mut bitmap, mut upcase) = (None, None);
    for e in root_dir.data.chunks_exact(32).take_while(|e| e[0] != 0) {
        let stream = Stream { first: rd32(e, 20), length: rd64(e, 24), valid: rd64(e, 24), contiguous: false };
        match e[0] {
            BITMAP if (e[1] & 1) as u64 == active => bitmap = Some(stream),
            UPCASE => upcase = Some((stream, rd32(e, 4))),
            _ => {}
        }
    }
    let (upcase, expected) = upcase.ok_or("exFAT up-case table missing")?;
    if upcase.length == 0 || upcase.length > 128 * 1024 * 2 {
        return Err("damaged exFAT up-case table");
    }
    let upcase_clusters = fs.stream_clusters(&upcase)?;
    let mut raw = alloc::vec![0u8; (upcase.length as usize).div_ceil(512) * 512];
    fs.read_clusters(&upcase_clusters, &mut raw)?;
    raw.truncate(upcase.length as usize);
    let upcase_ok = raw.iter().fold(0u32, |sum, &b| checksum32(sum, b)) == expected;
    fs.upcase = expand_upcase(&raw);

    if writable {
        if flags & VOLUME_DIRTY != 0 {
            return Err("volume is marked dirty: check it first, or mount read-only");
        }
        if fats != 1 {
            return Err("two FATs (TexFAT): mount read-only");
        }
        if !upcase_ok || !boot_checksum_ok(volume, scale)? {
            return Err("exFAT checksum mismatch: mount read-only");
        }
        let bitmap = bitmap.ok_or("exFAT allocation bitmap missing")?;
        let bytes = (clusters as u64).div_ceil(8);
        if bitmap.length < bytes || bytes > MAX_BITMAP {
            return Err("unsupported exFAT allocation bitmap: mount read-only");
        }
        fs.bitmap_clusters = fs.stream_clusters(&bitmap)?;
        let mut data = alloc::vec![0u8; (bytes as usize).div_ceil(512) * 512];
        fs.read_clusters(&fs.bitmap_clusters, &mut data)?;
        data.truncate(bytes as usize);
        fs.bitmap = data;
        fs.free = (2..clusters + 2).filter(|&c| !fs.used(c)).count() as u32;
        fs.system = root_dir.clusters;
        fs.system.extend_from_slice(&fs.bitmap_clusters);
        fs.system.extend_from_slice(&upcase_clusters);
        if fs.system.iter().any(|&c| !fs.used(c)) {
            return Err("damaged exFAT allocation bitmap: mount read-only");
        }
        fs.writable = true;
    }
    Ok(Some(Box::new(fs)))
}
