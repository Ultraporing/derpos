//! Directory entries: listing, lookup and creating entries.

use super::*;
use crate::fs::Walk;

/// The most entries a FAT directory holds (65536 of 32 bytes, 2 MiB).
const MAX_ENTRIES: u32 = 65536;

impl Fat32 {
    /// Sector and offset of directory entry `index`.
    pub(super) fn slot(&self, dir: u32, index: u32) -> Result<(u64, usize)> {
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

    pub(super) fn dir_get(&self, dir: u32, index: u32) -> Result<[u8; 32]> {
        let (lba, at) = self.slot(dir, index)?;
        Ok(self.sector(lba)?[at..at + 32].try_into().unwrap())
    }

    pub(super) fn dir_put(&self, dir: u32, index: u32, raw: &[u8; 32]) -> Result<()> {
        let (lba, at) = self.slot(dir, index)?;
        let mut s = self.sector(lba)?;
        s[at..at + 32].copy_from_slice(raw);
        self.put(lba, &s)
    }

    pub(super) fn entries(&self, dir: u32) -> Result<Vec<Entry>> {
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

    pub(super) fn find(&self, dir: u32, name: &str) -> Result<Option<Entry>> {
        Ok(self.entries(dir)?.into_iter().find(|e| same_name(&e.name, name)))
    }

    pub(super) fn resolve(&self, path: &str) -> Result<Entry> {
        let mut e = Entry {
            name: String::new(),
            attr: DIRECTORY,
            cluster: self.root,
            size: 0,
            dir: 0,
            index: 0,
            first_index: 0,
        };
        let mut walk = Walk::new(self.root as u64);
        for part in path.split('/').filter(|p| !p.is_empty()) {
            if e.attr & DIRECTORY == 0 {
                return Err("not a directory");
            }
            e = self.find(e.cluster, part)?.ok_or("not found")?;
            if e.attr & DIRECTORY != 0 {
                // only ".." may store 0 for the root, and no path holds ".."
                if e.cluster < 2 {
                    return Err("directory loop on the disk");
                }
                walk.enter(e.cluster as u64)?;
            }
        }
        Ok(e)
    }

    pub(super) fn parent<'a>(&self, path: &'a str) -> Result<(u32, &'a str)> {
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
    pub(super) fn grow_directory(&mut self, dir: u32) -> Result<()> {
        let last = *self.chain(dir, 65536)?.last().ok_or("damaged directory")?;
        let c = self.allocate(None)?;
        self.zero(c)?;
        self.fat_set(last, c)?;
        Ok(())
    }

    /// Finds `count` free slots in a row, growing the directory if needed.
    pub(super) fn free_run(&mut self, dir: u32, count: u32) -> Result<u32> {
        let (mut index, mut start, mut run) = (0, 0, 0);
        loop {
            // a chain that runs in a circle has no end to grow: stop at the most a directory can hold
            if index >= MAX_ENTRIES {
                return Err("directory full");
            }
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
                // only the end of the chain means more room is needed; a read error must not grow the directory
                // (and with it the disk) over and over
                Err("end of directory") => self.grow_directory(dir)?,
                Err(e) => return Err(e),
            }
        }
    }

    /// Is the short name `name` used in this directory?
    pub(super) fn short_exists(&self, dir: u32, name: &[u8; 11]) -> bool {
        let mut index = 0;
        while let (true, Ok(raw)) = (index < MAX_ENTRIES, self.dir_get(dir, index)) {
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
    pub(super) fn add_entry(&mut self, dir: u32, leaf: &str, attr: u8, cluster: u32, size: u32) -> Result<()> {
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
    pub(super) fn write_chain(&mut self, data: &[u8]) -> Result<u32> {
        if data.is_empty() {
            return Ok(0);
        }
        let cb = self.spc as usize * 512;
        let list = self.allocate_chain(None, 2, data.len().div_ceil(cb))?;
        // clusters that follow each other on the disk go out as one write
        let longest = (super::file::RUN_BYTES as usize / cb).max(1);
        let mut at = 0;
        while at < list.len() {
            let mut n = 1;
            while at + n < list.len() && n < longest && list[at + n] == list[at] + n as u32 {
                n += 1;
            }
            let chunk = &data[at * cb..data.len().min((at + n) * cb)];
            let lba = self.cluster_sector(list[at]);
            let whole = chunk.len() / 512 * 512;
            let mut result = if whole > 0 { self.put(lba, &chunk[..whole]) } else { Ok(()) };
            if result.is_ok() && whole < chunk.len() {
                let mut last = [0u8; 512];
                last[..chunk.len() - whole].copy_from_slice(&chunk[whole..]);
                result = self.put(lba + (whole / 512) as u64, &last);
            }
            if let Err(e) = result {
                self.free_chain(list[0]);
                return Err(e);
            }
            at += n;
        }
        Ok(list[0])
    }
}
