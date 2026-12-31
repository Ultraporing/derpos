//! FAT12 and FAT16, read only: floppy disks and old DOS disks. Short (8.3) names only; long names are skipped over.

use crate::block::Result;
use crate::fs::{DirEntry, FileSystem, Kind};
use crate::part::Volume;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

const DIRECTORY: u8 = 0x10;
const VOLUME_LABEL: u8 = 0x08;
const LONG_NAME: u8 = 0x0F;

struct Fat16 {
    volume: Volume,
    twelve: bool,
    spc: u64,
    fat: Vec<u8>,
    root_start: u64,
    root_sectors: u64,
    data_start: u64,
    clusters: u32,
}

struct Entry {
    name: String,
    attr: u8,
    cluster: u32,
    size: u32,
}

fn rd16(b: &[u8], at: usize) -> u32 {
    u16::from_le_bytes([b[at], b[at + 1]]) as u32
}

fn rd32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

/// Ok(None) means "this is not FAT12 or FAT16".
pub fn mount(volume: &Volume, _writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
    let mut s = [0u8; 512];
    volume.read(0, &mut s)?;
    let (spc, reserved, fats) = (s[13] as u64, rd16(&s, 14) as u64, s[16] as u64);
    let root_entries = rd16(&s, 17) as u64;
    let total = if rd16(&s, 19) != 0 { rd16(&s, 19) as u64 } else { rd32(&s, 32) as u64 };
    let fat_sectors = rd16(&s, 22) as u64;
    if rd16(&s, 11) != 512
        || spc == 0
        || !spc.is_power_of_two()
        || reserved == 0
        || fats == 0
        || fats > 2
        || root_entries == 0
        || fat_sectors == 0
        || total == 0
        || total > volume.sectors
        || s[21] < 0xF0
    {
        return Ok(None);
    }
    let root_start = reserved + fats * fat_sectors;
    let root_sectors = (root_entries * 32).div_ceil(512);
    let data_start = root_start + root_sectors;
    if total <= data_start {
        return Ok(None);
    }
    let clusters = ((total - data_start) / spc) as u32;
    if clusters == 0 || clusters >= 65525 {
        return Ok(None); // FAT32 or nonsense
    }
    let twelve = clusters < 4085;
    let mut fat = alloc::vec![0u8; fat_sectors as usize * 512];
    volume.read(reserved, &mut fat)?;
    Ok(Some(Box::new(Fat16 {
        volume: volume.clone(),
        twelve,
        spc,
        fat,
        root_start,
        root_sectors,
        data_start,
        clusters,
    })))
}

impl Fat16 {
    fn next(&self, cluster: u32) -> Option<u32> {
        let (value, end) = if self.twelve {
            let at = cluster as usize * 3 / 2;
            let pair = u16::from_le_bytes([*self.fat.get(at)?, *self.fat.get(at + 1)?]) as u32;
            (if cluster & 1 == 1 { pair >> 4 } else { pair & 0xFFF }, 0xFF8)
        } else {
            let at = cluster as usize * 2;
            (u16::from_le_bytes([*self.fat.get(at)?, *self.fat.get(at + 1)?]) as u32, 0xFFF8)
        };
        (value < end && value >= 2 && value < self.clusters + 2).then_some(value)
    }

    fn chain(&self, start: u32) -> Result<Vec<u32>> {
        let mut out = Vec::new();
        let mut at = start;
        while at >= 2 && at < self.clusters + 2 {
            out.push(at);
            if out.len() > self.clusters as usize {
                return Err("damaged cluster chain");
            }
            match self.next(at) {
                Some(n) => at = n,
                None => break,
            }
        }
        Ok(out)
    }

    fn cluster_data(&self, cluster: u32) -> Result<Vec<u8>> {
        let mut out = alloc::vec![0u8; self.spc as usize * 512];
        self.volume.read(self.data_start + (cluster as u64 - 2) * self.spc, &mut out)?;
        Ok(out)
    }

    /// The entries of a directory: cluster 0 is the root.
    fn entries(&self, cluster: u32) -> Result<Vec<Entry>> {
        let raw = if cluster == 0 {
            let mut raw = alloc::vec![0u8; self.root_sectors as usize * 512];
            self.volume.read(self.root_start, &mut raw)?;
            raw
        } else {
            let mut raw = Vec::new();
            for c in self.chain(cluster)? {
                raw.extend_from_slice(&self.cluster_data(c)?);
            }
            raw
        };
        let mut out = Vec::new();
        for e in raw.chunks_exact(32) {
            if e[0] == 0 {
                break;
            }
            if e[0] == 0xE5 || e[11] == LONG_NAME || e[11] & VOLUME_LABEL != 0 || e[0] == b'.' {
                continue;
            }
            let mut stem = e[0..8].to_vec();
            if stem[0] == 0x05 {
                stem[0] = 0xE5;
            }
            let text = |b: &[u8]| -> String { b.iter().map(|&c| c as char).collect::<String>().trim_end().into() };
            let (stem, ext) = (text(&stem), text(&e[8..11]));
            let name = if ext.is_empty() { stem } else { alloc::format!("{stem}.{ext}") };
            out.push(Entry { name, attr: e[11], cluster: rd16(e, 26), size: rd32(e, 28) });
        }
        Ok(out)
    }

    fn resolve(&self, path: &str) -> Result<Option<Entry>> {
        let mut cluster = 0;
        let mut found: Option<Entry> = None;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            let entry = self
                .entries(cluster)?
                .into_iter()
                .find(|e| e.name.eq_ignore_ascii_case(part))
                .ok_or("no such file or directory")?;
            if entry.attr & DIRECTORY != 0 {
                cluster = entry.cluster;
            }
            found = Some(entry);
        }
        Ok(found)
    }
}

impl FileSystem for Fat16 {
    fn links(&self) -> bool {
        false
    }

    fn name(&self) -> &'static str {
        if self.twelve { "FAT12" } else { "FAT16" }
    }

    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let cluster = match self.resolve(path)? {
            None => 0,
            Some(e) if e.attr & DIRECTORY != 0 => e.cluster,
            Some(_) => return Err("not a directory"),
        };
        Ok(self
            .entries(cluster)?
            .into_iter()
            .map(|e| DirEntry {
                kind: if e.attr & DIRECTORY != 0 { Kind::Directory } else { Kind::File },
                size: e.size as u64,
                name: e.name,
            })
            .collect())
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        let Some(e) = self.resolve(path)? else { return Err("is a directory") };
        if e.attr & DIRECTORY != 0 {
            return Err("is a directory");
        }
        if e.size as u64 > crate::mem::file_limit() {
            return Err("file too large");
        }
        // the last cluster may reach over the end
        let room = e.size as usize + self.spc as usize * 512;
        let mut data = crate::mem::file_buffer(room)?;
        data.clear();
        for c in self.chain(e.cluster)? {
            if data.len() >= e.size as usize {
                break;
            }
            data.extend_from_slice(&self.cluster_data(c)?);
        }
        if data.len() < e.size as usize {
            return Err("damaged cluster chain");
        }
        data.truncate(e.size as usize);
        Ok(data)
    }
}
