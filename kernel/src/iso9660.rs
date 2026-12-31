//! ISO 9660 with Joliet long names, read only: CD-ROM and DVD images and discs. Rock Ridge is not read; discs
//! without Joliet show their 8.3 names (the ";1" version and a trailing dot are dropped).

use crate::block::Result;
use crate::fs::Walk;
use crate::fs::{DirEntry, FileSystem, Kind};
use crate::part::Volume;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

/// 2048-byte logical sectors on a volume of 512-byte sectors.
const RATIO: u64 = 4;
const MAX_DIR: u32 = 16 * 1024 * 1024;

struct Iso {
    volume: Volume,
    joliet: bool,
    root: (u32, u32), // extent and size of the root directory
}

struct Entry {
    name: String,
    directory: bool,
    extent: u32,
    size: u32,
}

fn rd32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// True if the volume has an ISO 9660 primary descriptor at sector 16 (what `part` looks for on a disc without MBR).
pub fn is_iso(volume_sector_64: &[u8]) -> bool {
    volume_sector_64.len() >= 6 && volume_sector_64[1..6] == *b"CD001" && volume_sector_64[0] == 1
}

pub fn mount(volume: &Volume, _writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
    let mut sector = alloc::vec![0u8; 2048];
    let mut primary = None;
    let mut joliet = None;
    for lba in 16..48u64 {
        if volume.sectors <= lba * RATIO + RATIO {
            break;
        }
        volume.read(lba * RATIO, &mut sector)?;
        if sector[1..6] != *b"CD001" {
            if lba == 16 {
                return Ok(None);
            }
            break;
        }
        match sector[0] {
            1 => primary = Some((rd32(&sector, 156 + 2), rd32(&sector, 156 + 10))),
            // a supplementary descriptor with the Joliet escape sequences %/@ %/C %/E
            2 if matches!(&sector[88..91], b"%/@" | b"%/C" | b"%/E") => {
                joliet = Some((rd32(&sector, 156 + 2), rd32(&sector, 156 + 10)));
            }
            255 => break,
            _ => {}
        }
    }
    let (root, is_joliet) = match (joliet, primary) {
        (Some(j), _) => (j, true),
        (None, Some(p)) => (p, false),
        _ => return Ok(None),
    };
    if root.1 == 0 || root.1 > MAX_DIR {
        return Err("damaged ISO 9660 volume");
    }
    Ok(Some(Box::new(Iso { volume: volume.clone(), joliet: is_joliet, root })))
}

impl Iso {
    fn read(&self, extent: u32, size: u32) -> Result<Vec<u8>> {
        let sectors = (size as usize).div_ceil(2048);
        let start = extent as u64 * RATIO;
        // before the buffer is made: a record can claim 4 GiB on a disc of a few MiB
        if start + sectors as u64 * RATIO > self.volume.sectors {
            return Err("file extends beyond the disc");
        }
        let mut data = crate::mem::file_buffer(sectors * 2048)?;
        self.volume.read(start, &mut data)?;
        data.truncate(size as usize);
        Ok(data)
    }

    fn entries(&self, extent: u32, size: u32) -> Result<Vec<Entry>> {
        if size > MAX_DIR {
            return Err("damaged ISO 9660 volume: directory too big");
        }
        let raw = self.read(extent, size)?;
        let mut out = Vec::new();
        let mut at = 0;
        while at < raw.len() {
            let length = raw[at] as usize;
            if length == 0 {
                at = (at / 2048 + 1) * 2048; // records do not cross sectors
                continue;
            }
            if length < 34 || at + length > raw.len() {
                break;
            }
            let record = &raw[at..at + length];
            at += length;
            let name_length = record[32] as usize;
            let Some(name) = record.get(33..33 + name_length) else { break };
            if name == [0] || name == [1] {
                continue; // "." and ".."
            }
            let name = if self.joliet {
                let units: Vec<u16> = name.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
                char::decode_utf16(units).map(|c| c.unwrap_or('?')).collect::<String>()
            } else {
                name.iter().map(|&c| c as char).collect::<String>()
            };
            let name = name.split(';').next().unwrap_or("").trim_end_matches('.').into();
            out.push(Entry { name, directory: record[25] & 2 != 0, extent: rd32(record, 2), size: rd32(record, 10) });
        }
        Ok(out)
    }

    /// None is the root directory.
    fn resolve(&self, path: &str) -> Result<Option<Entry>> {
        let mut dir = self.root;
        let mut found = None;
        let mut walk = Walk::new(dir.0 as u64);
        for part in path.split('/').filter(|p| !p.is_empty()) {
            let entry = self
                .entries(dir.0, dir.1)?
                .into_iter()
                .find(|e| e.name.eq_ignore_ascii_case(part))
                .ok_or("no such file or directory")?;
            if entry.directory {
                walk.enter(entry.extent as u64)?;
                dir = (entry.extent, entry.size);
            }
            found = Some(entry);
        }
        Ok(found)
    }
}

impl FileSystem for Iso {
    fn links(&self) -> bool {
        false
    }

    fn name(&self) -> &'static str {
        if self.joliet { "ISO 9660 (Joliet)" } else { "ISO 9660" }
    }

    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let (extent, size) = match self.resolve(path)? {
            None => self.root,
            Some(e) if e.directory => (e.extent, e.size),
            Some(_) => return Err("not a directory"),
        };
        Ok(self
            .entries(extent, size)?
            .into_iter()
            .map(|e| DirEntry {
                kind: if e.directory { Kind::Directory } else { Kind::File },
                size: e.size as u64,
                name: e.name,
            })
            .collect())
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        let Some(e) = self.resolve(path)? else { return Err("is a directory") };
        if e.directory {
            return Err("is a directory");
        }
        if e.size as u64 > crate::mem::file_limit() {
            return Err("file too large");
        }
        self.read(e.extent, e.size)
    }
}
