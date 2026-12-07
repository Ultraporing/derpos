//! Writing directory entry sets and storing new content.

use super::*;

impl ExFat {
    /// Writes `bytes` at entry `slot` of the directory in `clusters`.
    pub(super) fn put_entries(&self, clusters: &[u32], slot: usize, bytes: &[u8]) -> Result<()> {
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
    pub(super) fn find_space(&self, dir: &Dir, count: usize) -> Result<Space> {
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
    pub(super) fn grow_dir(&mut self, dir: &mut Dir, grow: usize) -> Result<()> {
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
    pub(super) fn set_stream(set: &mut [u8], first: u32, length: u64, contiguous: bool) {
        let flags = ALLOCATION_POSSIBLE | if contiguous && length != 0 { NO_FAT_CHAIN } else { 0 };
        set[33] = flags;
        wr64(set, 32 + 8, length);
        wr32(set, 32 + 20, if length != 0 { first } else { 0 });
        wr64(set, 32 + 24, length);
        let sum = set_checksum(set);
        wr16(set, 2, sum);
    }

    pub(super) fn new_name(&self, name: &str) -> Result<Vec<u16>> {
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
    pub(super) fn new_set(&self, name: &[u16], attributes: u16) -> Vec<u8> {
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
    pub(super) fn store(&mut self, clusters: &[u32], contiguous: bool, data: &[u8]) -> Result<()> {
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
}
