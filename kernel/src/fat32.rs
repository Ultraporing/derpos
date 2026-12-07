//! FAT32 with long names (VFAT). Read-only unless asked.

use crate::block::Result;
use crate::fs::{DirEntry, FileSystem, Kind};
use crate::part::Volume;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

fn max_file() -> u64 {
    crate::mem::file_limit()
}
const READ_ONLY: u8 = 0x01;
const VOLUME_LABEL: u8 = 0x08;
const DIRECTORY: u8 = 0x10;
const ARCHIVE: u8 = 0x20;
const LONG_NAME: u8 = 0x0F;

struct Fat32 {
    volume: Volume,
    writable: bool,
    info_invalidated: bool,
    spc: u32,
    fat_start: u64,
    fat_sectors: u64,
    fats: u64,
    data_start: u64,
    clusters: u32,
    root: u32,
    info_sector: u64,
}

struct Entry {
    name: String,
    attr: u8,
    cluster: u32,
    size: u32,
    dir: u32, // directory holding the entry; 0 for the root itself
    index: u32,
    first_index: u32,
}

fn rd16(b: &[u8], at: usize) -> u32 {
    u16::from_le_bytes([b[at], b[at + 1]]) as u32
}

fn rd32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn wr32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn wr16(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 2].copy_from_slice(&(v as u16).to_le_bytes());
}

fn same_name(a: &str, b: &str) -> bool {
    a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
}

fn checksum(name: &[u8]) -> u8 {
    name[..11].iter().fold(0u8, |sum, &b| sum.rotate_right(1).wrapping_add(b))
}

fn short_name(name: &str) -> Result<([u8; 11], u8)> {
    let (base, ext) = name.split_once('.').unwrap_or((name, ""));
    if base.is_empty() || base.len() > 8 || ext.len() > 3 {
        return Err("name too long (8.3)");
    }
    let mut out = [b' '; 11];
    let mut flags = 0;
    for (part, offset, flag) in [(base, 0, 0x08), (ext, 8, 0x10)] {
        for (i, c) in part.bytes().enumerate() {
            if !(c.is_ascii_alphanumeric() || b"_-~".contains(&c)) {
                return Err("only 8.3 names (a-z 0-9 _ - ~) can be created");
            }
            out[offset + i] = c.to_ascii_uppercase();
        }
        if part.bytes().any(|c| c.is_ascii_lowercase()) && !part.bytes().any(|c| c.is_ascii_uppercase()) {
            flags |= flag;
        }
    }
    Ok((out, flags))
}

/// The 8.3 name of `leaf` if it is stored in a short entry alone, without losing
/// anything (case included); None if a long name is needed.
fn plain_short(leaf: &str) -> Option<([u8; 11], u8)> {
    let (name, flags) = short_name(leaf).ok()?;
    let part = |bytes: &[u8], lower: bool| -> String {
        bytes
            .iter()
            .take_while(|&&b| b != b' ')
            .map(|&b| if lower { b.to_ascii_lowercase() } else { b } as char)
            .collect()
    };
    let mut shown = part(&name[..8], flags & 0x08 != 0);
    let ext = part(&name[8..], flags & 0x10 != 0);
    if !ext.is_empty() {
        shown.push('.');
        shown.push_str(&ext);
    }
    (shown == leaf).then_some((name, flags))
}

/// A long name must be valid for Windows too.
fn check_long_name(leaf: &str) -> Result<()> {
    if leaf.is_empty() || leaf.encode_utf16().count() > 255 {
        return Err("name too long (255 characters at most)");
    }
    if leaf.chars().any(|c| c.is_control() || "\"*/:<>?\\|".contains(c))
        || leaf.ends_with('.')
        || leaf.ends_with(' ')
        || leaf.starts_with(' ')
    {
        return Err("this name is not allowed on FAT");
    }
    Ok(())
}

/// The short alias for a long name, like NEWFIL~1.TXT. `n` makes it unique.
fn alias(leaf: &str, n: u32) -> [u8; 11] {
    let clean = |text: &str, limit: usize| -> Vec<u8> {
        text.chars()
            .filter(|&c| c != ' ' && c != '.')
            .map(|c| if c.is_ascii_alphanumeric() || "_-~$".contains(c) { c.to_ascii_uppercase() as u8 } else { b'_' })
            .take(limit)
            .collect()
    };
    let trimmed = leaf.trim_start_matches('.');
    let (base, ext) = match trimmed.rfind('.') {
        Some(dot) => (&trimmed[..dot], &trimmed[dot + 1..]),
        None => (trimmed, ""),
    };
    let tail = alloc::format!("~{n}");
    let mut base = clean(base, 8 - tail.len());
    if base.is_empty() {
        base.push(b'_');
    }
    base.extend_from_slice(tail.as_bytes());
    let mut out = [b' '; 11];
    out[..base.len()].copy_from_slice(&base);
    let ext = clean(ext, 3);
    out[8..8 + ext.len()].copy_from_slice(&ext);
    out
}

/// The long name entries for `leaf`, in the order they are stored (last part first).
fn long_entries(leaf: &str, short: &[u8; 11]) -> Vec<[u8; 32]> {
    const POSITIONS: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
    let mut units: Vec<u16> = leaf.encode_utf16().collect();
    if units.len() % 13 != 0 {
        units.push(0);
    }
    while units.len() % 13 != 0 {
        units.push(0xFFFF);
    }
    let count = units.len() / 13;
    let sum = checksum(short);
    (0..count)
        .rev()
        .map(|k| {
            let mut raw = [0u8; 32];
            raw[0] = (k + 1) as u8 | if k + 1 == count { 0x40 } else { 0 };
            raw[11] = LONG_NAME;
            raw[13] = sum;
            for (i, &at) in POSITIONS.iter().enumerate() {
                wr16(&mut raw, at, units[k * 13 + i] as u32);
            }
            raw
        })
        .collect()
}

fn make_entry(name: &[u8; 11], flags: u8, attr: u8, cluster: u32, size: u32) -> [u8; 32] {
    let mut raw = [0u8; 32];
    raw[..11].copy_from_slice(name);
    raw[11] = attr;
    raw[12] = flags;
    let stamp = crate::clock::dos_stamp();
    for at in [16, 18, 24] {
        wr16(&mut raw, at, stamp >> 16);
    }
    for at in [14, 22] {
        wr16(&mut raw, at, stamp & 0xFFFF);
    }
    wr16(&mut raw, 20, cluster >> 16);
    wr16(&mut raw, 26, cluster);
    wr32(&mut raw, 28, size);
    raw
}

impl Fat32 {
    fn sector(&self, lba: u64) -> Result<[u8; 512]> {
        let mut s = [0u8; 512];
        self.volume.read(lba, &mut s)?;
        Ok(s)
    }

    fn put(&self, lba: u64, data: &[u8]) -> Result<()> {
        if !self.writable || lba == 0 {
            return Err("write refused");
        }
        self.volume.write(lba, data)
    }

    fn valid(&self, c: u32) -> bool {
        c >= 2 && c < self.clusters + 2
    }

    fn cluster_sector(&self, c: u32) -> u64 {
        self.data_start + (c - 2) as u64 * self.spc as u64
    }

    fn fat_get(&self, c: u32) -> Result<u32> {
        if !self.valid(c) {
            return Err("damaged cluster chain");
        }
        Ok(rd32(&self.sector(self.fat_start + c as u64 / 128)?, (c % 128) as usize * 4) & 0x0FFF_FFFF)
    }

    fn fat_set(&self, c: u32, value: u32) -> Result<()> {
        if !self.valid(c) {
            return Err("damaged cluster chain");
        }
        let mut s = self.sector(self.fat_start + c as u64 / 128)?;
        let at = (c % 128) as usize * 4;
        let old = rd32(&s, at);
        wr32(&mut s, at, old & 0xF000_0000 | value);
        for f in 0..self.fats {
            self.put(self.fat_start + f * self.fat_sectors + c as u64 / 128, &s)?;
        }
        Ok(())
    }

    /// The free cluster count is only a hint: mark it unknown.
    fn invalidate_info(&mut self) -> Result<()> {
        if self.info_invalidated || self.info_sector == 0 {
            return Ok(());
        }
        let mut s = self.sector(self.info_sector)?;
        if rd32(&s, 0) == 0x4161_5252 && rd32(&s, 484) == 0x6141_7272 {
            wr32(&mut s, 488, u32::MAX);
            wr32(&mut s, 492, u32::MAX);
            self.put(self.info_sector, &s)?;
        }
        self.info_invalidated = true;
        Ok(())
    }

    fn free_chain(&mut self, mut c: u32) {
        for _ in 0..self.clusters {
            if !self.valid(c) {
                return;
            }
            let Ok(next) = self.fat_get(c) else { return };
            if self.fat_set(c, 0).is_err() {
                return;
            }
            c = next;
        }
    }

    /// Allocates one cluster as end of chain and links it after `previous`.
    fn allocate(&mut self, previous: Option<u32>) -> Result<u32> {
        self.allocate_from(previous, 2)
    }

    /// Like `allocate`, searching from cluster `start` on (a hint that avoids rescanning the front of the FAT).
    fn allocate_from(&mut self, previous: Option<u32>, start: u32) -> Result<u32> {
        let start = start.max(2);
        let mut s = [0u8; 512];
        for c in start..self.clusters + 2 {
            if c % 128 == 0 || c == start {
                s = self.sector(self.fat_start + c as u64 / 128)?;
            }
            if rd32(&s, (c % 128) as usize * 4) & 0x0FFF_FFFF != 0 {
                continue;
            }
            self.invalidate_info()?;
            self.fat_set(c, 0x0FFF_FFFF)?;
            if let Some(p) = previous {
                self.fat_set(p, c)?;
            }
            return Ok(c);
        }
        Err("disk full")
    }

    fn zero(&self, c: u32) -> Result<()> {
        for i in 0..self.spc as u64 {
            self.put(self.cluster_sector(c) + i, &[0; 512])?;
        }
        Ok(())
    }

    /// All clusters of a chain, bounded.
    fn chain(&self, mut c: u32, limit: usize) -> Result<Vec<u32>> {
        let mut out = Vec::new();
        while self.valid(c) && out.len() < limit {
            out.push(c);
            c = self.fat_get(c)?;
        }
        Ok(out)
    }

    /// Sector and offset of directory entry `index`.
    fn slot(&self, dir: u32, index: u32) -> Result<(u64, usize)> {
        let per = self.spc * 16;
        let mut c = dir;
        for _ in 0..index / per {
            c = self.fat_get(c)?;
        }
        if !self.valid(c) {
            return Err("end of directory");
        }
        Ok((self.cluster_sector(c) + (index % per / 16) as u64, (index % 16) as usize * 32))
    }

    fn dir_get(&self, dir: u32, index: u32) -> Result<[u8; 32]> {
        let (lba, at) = self.slot(dir, index)?;
        Ok(self.sector(lba)?[at..at + 32].try_into().unwrap())
    }

    fn dir_put(&self, dir: u32, index: u32, raw: &[u8; 32]) -> Result<()> {
        let (lba, at) = self.slot(dir, index)?;
        let mut s = self.sector(lba)?;
        s[at..at + 32].copy_from_slice(raw);
        self.put(lba, &s)
    }

    fn entries(&self, dir: u32) -> Result<Vec<Entry>> {
        const POSITIONS: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
        let mut out = Vec::new();
        let mut long = [0u16; 260];
        let mut long_start: Option<(u32, u8)> = None;
        'clusters: for (n, c) in self.chain(dir, 65536 / (self.spc as usize * 16) + 1)?.into_iter().enumerate() {
            for s in 0..self.spc {
                let data = self.sector(self.cluster_sector(c) + s as u64)?;
                for (i, raw) in data.chunks_exact(32).enumerate() {
                    let at = n as u32 * self.spc * 16 + s * 16 + i as u32;
                    match raw[0] {
                        0 => break 'clusters,
                        0xE5 => {
                            long_start = None;
                            continue;
                        }
                        _ => {}
                    }
                    if raw[11] & 0x3F == LONG_NAME {
                        let sequence = (raw[0] & 0x1F) as usize;
                        if raw[0] & 0x40 != 0 {
                            long = [0; 260];
                            long_start = Some((at, raw[13]));
                        }
                        if (1..=20).contains(&sequence) && long_start.is_some_and(|l| l.1 == raw[13]) {
                            for (k, &p) in POSITIONS.iter().enumerate() {
                                long[(sequence - 1) * 13 + k] = rd16(raw, p) as u16;
                            }
                        }
                        continue;
                    }
                    let start = long_start.take().filter(|l| l.1 == checksum(raw));
                    if raw[11] & VOLUME_LABEL != 0 {
                        continue;
                    }
                    let name = match start {
                        Some(_) => {
                            let len = long.iter().position(|&u| u == 0 || u == 0xFFFF).unwrap_or(long.len());
                            String::from_utf16_lossy(&long[..len])
                        }
                        None => {
                            let part = |bytes: &[u8], lower: bool| -> String {
                                bytes
                                    .iter()
                                    .take_while(|&&b| b != b' ')
                                    .map(|&b| if lower { b.to_ascii_lowercase() } else { b } as char)
                                    .collect()
                            };
                            let mut name = part(&raw[..8], raw[12] & 0x08 != 0);
                            let ext = part(&raw[8..11], raw[12] & 0x10 != 0);
                            if !ext.is_empty() {
                                name.push('.');
                                name.push_str(&ext);
                            }
                            name
                        }
                    };
                    out.push(Entry {
                        name,
                        attr: raw[11],
                        cluster: rd16(raw, 20) << 16 | rd16(raw, 26),
                        size: rd32(raw, 28),
                        dir,
                        index: at,
                        first_index: start.map_or(at, |l| l.0),
                    });
                }
            }
        }
        Ok(out)
    }

    fn find(&self, dir: u32, name: &str) -> Result<Option<Entry>> {
        Ok(self.entries(dir)?.into_iter().find(|e| same_name(&e.name, name)))
    }

    fn resolve(&self, path: &str) -> Result<Entry> {
        let mut e = Entry {
            name: String::new(),
            attr: DIRECTORY,
            cluster: self.root,
            size: 0,
            dir: 0,
            index: 0,
            first_index: 0,
        };
        for part in path.split('/').filter(|p| !p.is_empty()) {
            if e.attr & DIRECTORY == 0 {
                return Err("not a directory");
            }
            // ".." entries pointing at the root store cluster 0
            let dir = if e.cluster == 0 { self.root } else { e.cluster };
            e = self.find(dir, part)?.ok_or("not found")?;
        }
        Ok(e)
    }

    fn parent<'a>(&self, path: &'a str) -> Result<(u32, &'a str)> {
        let (parent, leaf) = path.rsplit_once('/').ok_or("invalid path")?;
        if leaf.is_empty() {
            return Err("invalid path");
        }
        let e = self.resolve(parent)?;
        if e.attr & DIRECTORY == 0 {
            return Err("not a directory");
        }
        Ok((e.cluster, leaf))
    }

    /// Adds a cluster to a directory.
    fn grow_directory(&mut self, dir: u32) -> Result<()> {
        let last = *self.chain(dir, 65536)?.last().ok_or("damaged directory")?;
        let c = self.allocate(None)?;
        self.zero(c)?;
        self.fat_set(last, c)?;
        Ok(())
    }

    /// Finds `count` free slots in a row, growing the directory if needed.
    fn free_run(&mut self, dir: u32, count: u32) -> Result<u32> {
        let (mut index, mut start, mut run) = (0, 0, 0);
        loop {
            match self.dir_get(dir, index) {
                Ok(raw) if raw[0] == 0 || raw[0] == 0xE5 => {
                    if run == 0 {
                        start = index;
                    }
                    run += 1;
                    if run == count {
                        return Ok(start);
                    }
                    index += 1;
                }
                Ok(_) => {
                    run = 0;
                    index += 1;
                }
                Err(_) => {
                    if index >= 65536 {
                        return Err("directory full");
                    }
                    self.grow_directory(dir)?;
                }
            }
        }
    }

    /// Is the short name `name` used in this directory?
    fn short_exists(&self, dir: u32, name: &[u8; 11]) -> bool {
        let mut index = 0;
        while let Ok(raw) = self.dir_get(dir, index) {
            if raw[0] == 0 {
                return false;
            }
            if raw[0] != 0xE5 && raw[11] & 0x3F != LONG_NAME && raw[..11] == name[..] {
                return true;
            }
            index += 1;
        }
        false
    }

    /// Writes the directory entry for a new file or folder, with a long name when needed.
    fn add_entry(&mut self, dir: u32, leaf: &str, attr: u8, cluster: u32, size: u32) -> Result<()> {
        let (longs, short, flags) = match plain_short(leaf) {
            Some((short, flags)) => {
                if self.short_exists(dir, &short) {
                    return Err("a file with this short name exists");
                }
                (Vec::new(), short, flags)
            }
            None => {
                check_long_name(leaf)?;
                let short = (1..1_000_000)
                    .map(|n| alias(leaf, n))
                    .find(|a| !self.short_exists(dir, a))
                    .ok_or("no free short name")?;
                (long_entries(leaf, &short), short, 0)
            }
        };
        let first = self.free_run(dir, longs.len() as u32 + 1)?;
        // the short entry goes last: until then the long entries are orphans that readers skip
        for (i, raw) in longs.iter().enumerate() {
            self.dir_put(dir, first + i as u32, raw)?;
        }
        self.dir_put(dir, first + longs.len() as u32, &make_entry(&short, flags, attr, cluster, size))
    }

    /// Writes data into a new chain and returns its first cluster.
    fn write_chain(&mut self, data: &[u8]) -> Result<u32> {
        let (mut first, mut previous) = (0, None);
        for chunk in data.chunks(self.spc as usize * 512) {
            let result = self.allocate(previous).and_then(|c| {
                if first == 0 {
                    first = c;
                }
                previous = Some(c);
                let mut padded = chunk.to_vec();
                padded.resize(chunk.len().div_ceil(512) * 512, 0);
                self.put(self.cluster_sector(c), &padded)
            });
            if let Err(e) = result {
                self.free_chain(first);
                return Err(e);
            }
        }
        Ok(first)
    }

    fn writable_check(&self) -> Result<()> {
        if self.writable { Ok(()) } else { Err("read-only (use: mount <volume> -w)") }
    }

    // ---- positional access ----

    fn cluster_bytes(&self) -> u64 {
        self.spc as u64 * 512
    }

    /// The cluster after `c` in its chain; an error at the end or in a damaged chain.
    fn step(&self, c: u32) -> Result<u32> {
        let next = self.fat_get(c)?;
        if self.valid(next) { Ok(next) } else { Err("damaged cluster chain") }
    }

    /// The cluster `n` links behind `c`.
    fn walk(&self, mut c: u32, n: u64) -> Result<u32> {
        for _ in 0..n {
            c = self.step(c)?;
        }
        if self.valid(c) { Ok(c) } else { Err("damaged cluster chain") }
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

    /// A file that may be written to.
    fn file_entry(&self, path: &str) -> Result<Entry> {
        let e = self.resolve(path)?;
        if e.attr & (DIRECTORY | READ_ONLY) != 0 {
            return Err("is a directory or write protected");
        }
        Ok(e)
    }

    /// Stores first cluster and size in the directory entry.
    fn update_entry(&self, e: &Entry, cluster: u32, size: u32) -> Result<()> {
        let mut raw = self.dir_get(e.dir, e.index)?;
        wr16(&mut raw, 20, cluster >> 16);
        wr16(&mut raw, 26, cluster);
        wr32(&mut raw, 28, size);
        raw[11] |= ARCHIVE;
        let stamp = crate::clock::dos_stamp();
        wr16(&mut raw, 22, stamp & 0xFFFF);
        for at in [18, 24] {
            wr16(&mut raw, at, stamp >> 16);
        }
        self.dir_put(e.dir, e.index, &raw)
    }

    /// Writes `data` at `offset`, growing the chain if the file gets longer (a gap is filled with zeros).
    /// The directory entry is only touched when size or first cluster change.
    fn write_core(&mut self, e: &Entry, offset: u64, data: &[u8]) -> Result<()> {
        let cb = self.cluster_bytes();
        let size = e.size as u64;
        let end = offset.checked_add(data.len() as u64).filter(|&n| n <= u32::MAX as u64).ok_or("file too large")?;
        let new_size = end.max(size);
        let (old_n, new_n) = (size.div_ceil(cb), new_size.div_ceil(cb));
        let mut first = if old_n == 0 { 0 } else { e.cluster };
        if new_n > old_n {
            let tail = if old_n > 0 { Some(self.walk(first, old_n - 1)?) } else { None };
            let mut new_first = None;
            let (mut previous, mut hint) = (tail, 2);
            for _ in old_n..new_n {
                match self.allocate_from(previous, hint).or_else(|_| self.allocate_from(previous, 2)) {
                    Ok(c) => {
                        new_first.get_or_insert(c);
                        (previous, hint) = (Some(c), c + 1);
                    }
                    Err(err) => {
                        if let Some(nf) = new_first {
                            if let Some(t) = tail {
                                let _ = self.fat_set(t, 0x0FFF_FFFF);
                            }
                            self.free_chain(nf);
                        }
                        return Err(err);
                    }
                }
            }
            if old_n == 0 {
                first = new_first.ok_or("disk full")?;
            }
        }
        // Everything between the old end and the new data reads as zero.
        let from = offset.min(size);
        if from < end {
            let (mut idx, mut pos) = (from / cb, from);
            let mut c = self.walk(first, idx)?;
            loop {
                let start = idx * cb;
                let l = (end - pos).min(start + cb - pos);
                self.write_seg(c, (pos - start) as usize, l as usize, pos, offset, data, idx < old_n)?;
                pos += l;
                if pos >= end {
                    break;
                }
                idx += 1;
                c = self.step(c)?;
            }
        }
        if first != e.cluster || new_size != size {
            self.update_entry(e, first, new_size as u32)?;
        }
        Ok(())
    }

    /// Cuts the file to `len` bytes (less than its size) and frees the clusters behind.
    fn shrink(&mut self, e: &Entry, len: u64) -> Result<()> {
        let new_n = len.div_ceil(self.cluster_bytes());
        if new_n == 0 {
            self.update_entry(e, 0, 0)?;
            self.invalidate_info()?;
            self.free_chain(e.cluster);
            return Ok(());
        }
        let tail = self.walk(e.cluster, new_n - 1)?;
        let next = self.fat_get(tail)?;
        // Entry first: a crash then only loses clusters, never shares them.
        self.update_entry(e, e.cluster, len as u32)?;
        self.invalidate_info()?;
        self.fat_set(tail, 0x0FFF_FFFF)?;
        if self.valid(next) {
            self.free_chain(next);
        }
        Ok(())
    }
}

impl FileSystem for Fat32 {
    fn name(&self) -> &'static str {
        "FAT32"
    }

    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let e = self.resolve(path)?;
        if e.attr & DIRECTORY == 0 {
            return Err("not a directory");
        }
        let dir = if e.cluster == 0 { self.root } else { e.cluster };
        Ok(self
            .entries(dir)?
            .into_iter()
            .map(|e| DirEntry {
                kind: if e.attr & DIRECTORY != 0 { Kind::Directory } else { Kind::File },
                size: e.size as u64,
                name: e.name,
            })
            .collect())
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        let e = self.resolve(path)?;
        if e.attr & DIRECTORY != 0 {
            return Err("is a directory");
        }
        if e.size as u64 > max_file() {
            return Err("file too large");
        }
        let bytes = self.spc as usize * 512;
        let count = (e.size as usize).div_ceil(bytes);
        let chain = self.chain(e.cluster, count)?;
        if chain.len() != count {
            return Err("damaged cluster chain");
        }
        let mut data = alloc::vec![0u8; count * bytes];
        for (c, out) in chain.into_iter().zip(data.chunks_mut(bytes)) {
            self.volume.read(self.cluster_sector(c), out)?;
        }
        data.truncate(e.size as usize);
        Ok(data)
    }

    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        self.writable_check()?;
        let (dir, leaf) = self.parent(path)?;
        let size = u32::try_from(data.len()).map_err(|_| "file too large")?;
        let existing = self.find(dir, leaf)?;
        if existing.as_ref().is_some_and(|e| e.attr & (DIRECTORY | READ_ONLY) != 0) {
            return Err("is a directory or write protected");
        }
        if existing.is_none() && plain_short(leaf).is_none() {
            check_long_name(leaf)?;
        }
        let cluster = self.write_chain(data)?;
        match existing {
            // New data first, then the entry, then release the old chain.
            Some(e) => {
                let mut raw = self.dir_get(dir, e.index)?;
                wr16(&mut raw, 20, cluster >> 16);
                wr16(&mut raw, 26, cluster);
                wr32(&mut raw, 28, size);
                raw[11] |= ARCHIVE;
                let stamp = crate::clock::dos_stamp();
                wr16(&mut raw, 22, stamp & 0xFFFF);
                for at in [18, 24] {
                    wr16(&mut raw, at, stamp >> 16);
                }
                self.dir_put(dir, e.index, &raw)?;
                self.invalidate_info()?;
                self.free_chain(e.cluster);
            }
            None => {
                if let Err(e) = self.add_entry(dir, leaf, ARCHIVE, cluster, size) {
                    self.free_chain(cluster);
                    return Err(e);
                }
            }
        }
        self.volume.flush()
    }

    fn stat(&mut self, path: &str) -> Result<DirEntry> {
        let e = self.resolve(path)?;
        Ok(DirEntry {
            kind: if e.attr & DIRECTORY != 0 { Kind::Directory } else { Kind::File },
            size: e.size as u64,
            name: if e.dir == 0 { String::from("/") } else { e.name },
        })
    }

    fn ranges(&self) -> bool {
        true
    }

    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize> {
        let e = self.resolve(path)?;
        if e.attr & DIRECTORY != 0 {
            return Err("is a directory");
        }
        let size = e.size as u64;
        if offset >= size || out.is_empty() {
            return Ok(0);
        }
        let n = out.len().min((size - offset) as usize);
        let cb = self.cluster_bytes();
        let mut c = self.walk(e.cluster, offset / cb)?;
        let (mut a, mut done) = ((offset % cb) as usize, 0);
        while done < n {
            // Clusters that follow each other are read in one go.
            let (mut last, mut avail, mut next) = (c, cb as usize - a, 0);
            while done + avail < n {
                next = self.step(last)?;
                if next != last + 1 {
                    break;
                }
                (last, avail) = (next, avail + cb as usize);
            }
            let len = avail.min(n - done);
            self.read_seg(c, a, &mut out[done..done + len])?;
            done += len;
            (c, a) = (next, 0);
        }
        Ok(n)
    }

    fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<()> {
        self.writable_check()?;
        let e = self.file_entry(path)?;
        self.write_core(&e, offset, data)?;
        self.volume.flush()
    }

    fn set_len(&mut self, path: &str, len: u64) -> Result<()> {
        self.writable_check()?;
        let e = self.file_entry(path)?;
        if len > u32::MAX as u64 {
            return Err("file too large");
        }
        match len.cmp(&(e.size as u64)) {
            core::cmp::Ordering::Equal => return Ok(()),
            core::cmp::Ordering::Greater => self.write_core(&e, len, &[])?,
            core::cmp::Ordering::Less => self.shrink(&e, len)?,
        }
        self.volume.flush()
    }

    fn mkdir(&mut self, path: &str) -> Result<()> {
        self.writable_check()?;
        let (dir, leaf) = self.parent(path)?;
        if self.find(dir, leaf)?.is_some() {
            return Err("already exists");
        }
        if plain_short(leaf).is_none() {
            check_long_name(leaf)?;
        }
        let c = self.allocate(None)?;
        let up = if dir == self.root { 0 } else { dir };
        let result = (|| {
            self.zero(c)?;
            self.dir_put(c, 0, &make_entry(b".          ", 0, DIRECTORY, c, 0))?;
            self.dir_put(c, 1, &make_entry(b"..         ", 0, DIRECTORY, up, 0))?;
            self.add_entry(dir, leaf, DIRECTORY, c, 0)
        })();
        if result.is_err() {
            self.free_chain(c);
        }
        result.and_then(|()| self.volume.flush())
    }

    fn remove(&mut self, path: &str) -> Result<()> {
        self.writable_check()?;
        let e = self.resolve(path)?;
        if e.dir == 0 {
            return Err("cannot remove the root directory");
        }
        if e.attr & READ_ONLY != 0 {
            return Err("write protected");
        }
        if e.attr & DIRECTORY != 0 && self.entries(e.cluster)?.iter().any(|i| i.name != "." && i.name != "..") {
            return Err("directory not empty");
        }
        for i in e.first_index..=e.index {
            let mut raw = self.dir_get(e.dir, i)?;
            raw[0] = 0xE5;
            self.dir_put(e.dir, i, &raw)?;
        }
        self.invalidate_info()?;
        self.free_chain(e.cluster);
        self.volume.flush()
    }
}

/// Ok(None) means "this is not FAT32".
pub fn mount(volume: &Volume, writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
    let mut s = [0u8; 512];
    volume.read(0, &mut s)?;
    let (spc, reserved, fats) = (s[13] as u32, rd16(&s, 14) as u64, s[16] as u64);
    let (total, fat_sectors) = (rd32(&s, 32) as u64, rd32(&s, 36) as u64);
    if s[510..] != [0x55, 0xAA]
        || rd16(&s, 11) != 512
        || !spc.is_power_of_two()
        || reserved == 0
        || fats == 0
        || fats > 2
        || rd16(&s, 17) != 0
        || rd16(&s, 22) != 0
        || fat_sectors == 0
        || total > volume.sectors
    {
        return Ok(None);
    }
    let data_start = reserved + fats * fat_sectors;
    if total <= data_start {
        return Err("damaged FAT32 volume");
    }
    let clusters = ((total - data_start) / spc as u64).min(fat_sectors * 128 - 2) as u32;
    let info = rd16(&s, 48) as u64;
    let mut fat = Fat32 {
        volume: volume.clone(),
        writable: false,
        info_invalidated: false,
        spc,
        fat_start: reserved,
        fat_sectors,
        fats,
        data_start,
        clusters,
        root: rd32(&s, 44),
        info_sector: if info < reserved { info } else { 0 },
    };
    if !fat.valid(fat.root) {
        return Err("damaged FAT32 volume");
    }
    if writable {
        if rd16(&s, 40) & 0x80 != 0 {
            return Err("FAT mirroring is off: mount read-only");
        }
        if rd32(&fat.sector(reserved)?, 4) & 0x0C00_0000 != 0x0C00_0000 {
            return Err("volume is marked dirty: check it first, or mount read-only");
        }
        fat.writable = true;
    }
    Ok(Some(Box::new(fat)))
}
