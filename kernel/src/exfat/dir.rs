//! Directory loading, entry set parsing and path resolution.

use super::*;
use crate::fs::Walk;

impl ExFat {
    /// Parses the entry set starting at `slot`; None if it is not a sound one.
    pub(super) fn parse_set(data: &[u8], slot: usize) -> Option<Entry> {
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

    pub(super) fn entries(dir: &Dir) -> Vec<Entry> {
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

    pub(super) fn up(&self, u: u16) -> u16 {
        self.upcase[u as usize]
    }

    pub(super) fn find(&self, dir: &Dir, name: &str) -> Option<Entry> {
        let wanted: Vec<u16> = name.encode_utf16().map(|u| self.up(u)).collect();
        Self::entries(dir)
            .into_iter()
            .find(|e| e.name.len() == wanted.len() && e.name.iter().zip(&wanted).all(|(&a, &b)| self.up(a) == b))
    }

    pub(super) fn open_dir(&mut self, parent: &Dir, e: &Entry) -> Result<Dir> {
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
    pub(super) fn directory(&mut self, path: &str) -> Result<Dir> {
        let mut dir = self.root_dir()?;
        let mut walk = Walk::new(dir.clusters.first().map_or(0, |&c| c as u64));
        for part in path.split('/').filter(|p| !p.is_empty()) {
            let e = self.find(&dir, part).ok_or("not found")?;
            dir = self.open_dir(&dir, &e)?;
            if let Some(&first) = dir.clusters.first() {
                walk.enter(first as u64)?;
            }
        }
        Ok(dir)
    }

    /// The directory holding `path`, and the last name in it.
    pub(super) fn parent<'a>(&mut self, path: &'a str) -> Result<(Dir, &'a str)> {
        let (parent, leaf) = path.rsplit_once('/').ok_or("invalid path")?;
        if leaf.is_empty() {
            return Err("invalid path");
        }
        Ok((self.directory(parent)?, leaf))
    }

    // ---- writing ----
}
