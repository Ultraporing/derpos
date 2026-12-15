//! DerpFS host tool: format a partition of a GPT disk image, list, extract, check (port of tools/mkderpfs.py).
//!
//!     derptool mkderpfs format IMG PART [--set-type] [--label L] [--add HOSTFILE=/path ...]
//!     derptool mkderpfs ls     IMG PART [/path]       recursive listing
//!     derptool mkderpfs get    IMG PART /path OUT     extract a file
//!     derptool mkderpfs sum    IMG PART /path         size and byte sum, like the kernel's 'sum'
//!     derptool mkderpfs check  IMG PART [-v]          verify checksums and all invariants
//!
//! PART is the GPT entry number (1-based), as in d0p<PART>. This is an independent implementation
//! of docs/derpfs.md; 'check' exits with 1 if anything is wrong.

mod check;
mod format;
mod read;

use super::common::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};

use check::cmd_check;
use format::fmt;
use read::{cmd_get, cmd_ls};

const BS: usize = 4096;
const MAGIC: u32 = 0x4650_5244;
const FS_MAGIC: &[u8; 8] = b"DerpFS\0\0";
const BITS: u64 = ((BS - 32) * 8) as u64;
const T_SUPER: u8 = 1;
const T_NODE: u8 = 2;
const T_BITMAP: u8 = 3;
const INODE: u64 = 1;
const DIRENT: u64 = 2;
const INLINE: u64 = 3;
const EXTENT: u64 = 4;
const ROOT: u64 = 256;
const INLINE_MAX: usize = 1024;
const MAX_EXTENT: usize = 256;
const MAX_VALUE: usize = 1100;
const MAX_HEIGHT: u32 = 8;
const MAX_PTRS: usize = (BS - 32) / 32;

const USAGE: &str = "usage:
    derptool mkderpfs format IMG PART [--set-type] [--label L] [--add HOSTFILE=/path ...]
    derptool mkderpfs ls     IMG PART [/path]
    derptool mkderpfs get    IMG PART /path OUT
    derptool mkderpfs sum    IMG PART /path
    derptool mkderpfs check  IMG PART [-v]";

fn fnv(name: &[u8]) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for &b in name {
        h = (h ^ b as u64).wrapping_mul(0x100_0000_01B3);
    }
    h & 0x00FF_FFFF_FFFF_FFF8
}

fn key_x(t: u64, off: u64) -> u64 {
    t << 56 | off
}

/// Fills in the header of a 4096-byte block and its checksum.
fn seal(block: &mut [u8], blockno: u64, gen_: u64, typ: u8, level: u8, nitems: u16) {
    p32(block, 0, MAGIC);
    p32(block, 4, 0);
    p64(block, 8, blockno);
    p64(block, 16, gen_);
    block[24] = typ;
    block[25] = level;
    p16(block, 26, nitems);
    p32(block, 28, 0);
    let c = crc32c(block);
    p32(block, 4, c);
}

/// Returns (gen, level, nitems) or an error string.
fn verify(block: &[u8], blockno: u64, typ: u8) -> Result<(u64, u8, u16), String> {
    if block.len() != BS {
        return Err("short block".into());
    }
    if g32(block, 0) != MAGIC {
        return Err("bad magic".into());
    }
    let crc = g32(block, 4);
    let mut b = block.to_vec();
    p32(&mut b, 4, 0);
    if crc32c(&b) != crc {
        return Err("bad checksum".into());
    }
    let no = g64(block, 8);
    if no != blockno {
        return Err(format!("block number {no}, expected {blockno}"));
    }
    if block[24] != typ {
        return Err(format!("type {}, expected {typ}", block[24]));
    }
    Ok((g64(block, 16), block[25], g16(block, 26)))
}

struct Image {
    f: File,
    part: u64,
    start: u64,
    sectors: u64,
}

impl Image {
    fn open(path: &str, part: u64, write: bool) -> R<Image> {
        let mut f =
            io(std::fs::OpenOptions::new().read(true).write(write).open(path)).map_err(|e| format!("{path}: {e}"))?;
        io(f.seek(SeekFrom::Start(512)))?;
        let mut hdr = [0u8; 92];
        let n = io(f.read(&mut hdr))?;
        if n < 92 || &hdr[..8] != b"EFI PART" {
            return Err("no GPT".into());
        }
        let table = g64(&hdr, 72);
        let count = g32(&hdr, 80) as u64;
        let esize = g32(&hdr, 84) as u64;
        if !(1..=count).contains(&part) {
            return Err("no such partition".into());
        }
        io(f.seek(SeekFrom::Start(table * 512 + (part - 1) * esize)))?;
        let mut e = vec![0u8; esize as usize];
        io(f.read_exact(&mut e))?;
        let first = g64(&e, 32);
        let last = g64(&e, 40);
        if e[..16] == [0u8; 16] || last < first {
            return Err("partition entry is empty".into());
        }
        Ok(Image { f, part, start: first, sectors: last - first + 1 })
    }

    fn read(&mut self, block: u64, count: u64) -> R<Vec<u8>> {
        if block + count > (self.sectors - 1) / 8 {
            return Err(format!("block {block}+{count} outside the volume"));
        }
        io(self.f.seek(SeekFrom::Start(self.start * 512 + block * BS as u64)))?;
        let mut v = vec![0u8; count as usize * BS];
        io(self.f.read_exact(&mut v))?;
        Ok(v)
    }

    fn write(&mut self, block: u64, data: &[u8]) -> R<()> {
        io(self.f.seek(SeekFrom::Start(self.start * 512 + block * BS as u64)))?;
        io(self.f.write_all(data))
    }

    /// Sets this partition's GPT type to DerpFS in both tables and fixes all CRCs.
    fn set_type(&mut self) -> R<()> {
        let f = &mut self.f;
        io(f.seek(SeekFrom::Start(512)))?;
        let mut primary = [0u8; 512];
        io(f.read_exact(&mut primary))?;
        let backup_lba = g64(&primary, 32);
        for hdr_lba in [1u64, backup_lba] {
            io(f.seek(SeekFrom::Start(hdr_lba * 512)))?;
            let mut h = [0u8; 512];
            io(f.read_exact(&mut h))?;
            let hsize = g32(&h, 12) as usize;
            let table = g64(&h, 72);
            let count = g32(&h, 80) as usize;
            let esize = g32(&h, 84) as usize;
            io(f.seek(SeekFrom::Start(table * 512)))?;
            let mut entries = vec![0u8; count * esize];
            io(f.read_exact(&mut entries))?;
            let off = (self.part as usize - 1) * esize;
            entries[off..off + 16].copy_from_slice(&Uuid::parse(GPT_DERPFS).bytes_le());
            io(f.seek(SeekFrom::Start(table * 512)))?;
            io(f.write_all(&entries))?;
            p32(&mut h, 88, crc32(&entries));
            p32(&mut h, 16, 0);
            let c = crc32(&h[..hsize]);
            p32(&mut h, 16, c);
            io(f.seek(SeekFrom::Start(hdr_lba * 512)))?;
            io(f.write_all(&h))?;
        }
        Ok(())
    }
}

type Item = (u64, u64, Vec<u8>);

#[derive(Clone)]
struct Sb {
    gen_: u64,
    total: u64,
    area: (u64, u64),
    nb: u64,
    slot: u64,
    root: u64,
    root_gen: u64,
    height: u32,
    summary: u32,
    next_oid: u64,
    used: u64,
}

struct Inode {
    kind: u16,
    size: u64,
    parent: u64,
}

struct Dent {
    name: Vec<u8>,
    child: u64,
    kind: u8,
    off: u64,
    exact: bool,
}

struct Tables {
    inodes: BTreeMap<u64, Inode>,
    dirents: BTreeMap<u64, Vec<Dent>>,
    data: BTreeMap<u64, Vec<(u64, u64, Vec<u8>)>>,
}

struct Fs {
    img: Image,
    sbs: Vec<Sb>,
    sb: Sb,
}

pub fn run(a: &[String]) -> R<i32> {
    if a.len() < 3 {
        return Err(USAGE.into());
    }
    let (cmd, path) = (a[0].as_str(), a[1].as_str());
    let part: u64 = a[2].parse().map_err(|_| format!("bad partition number {}", a[2]))?;
    let rest = &a[3..];
    if cmd == "format" {
        let (mut label, mut adds, mut set_type) = ("DerpOS".to_string(), Vec::new(), false);
        let mut i = 0;
        while i < rest.len() {
            match rest[i].as_str() {
                "--set-type" => set_type = true,
                "--label" => {
                    i += 1;
                    label = rest.get(i).ok_or(USAGE)?.clone();
                }
                "--add" => {
                    i += 1;
                    adds.push(rest.get(i).ok_or(USAGE)?.clone());
                }
                _ => return Err(USAGE.into()),
            }
            i += 1;
        }
        let mut img = Image::open(path, part, true)?;
        fmt(&mut img, &label, &adds, set_type)?;
        return Ok(0);
    }
    let mut fs = Fs::new(Image::open(path, part, false)?)?;
    match cmd {
        "ls" => cmd_ls(&mut fs, rest.first().map_or("/", |s| s.as_str()))?,
        "get" => {
            let (p, out) = (rest.first().ok_or(USAGE)?, rest.get(1).ok_or(USAGE)?);
            let d = cmd_get(&mut fs, p)?;
            io(std::fs::write(out, d)).map_err(|e| format!("{out}: {e}"))?;
        }
        "sum" => {
            let d = cmd_get(&mut fs, rest.first().ok_or(USAGE)?)?;
            let s: u64 = d.iter().map(|&b| b as u64).sum();
            println!("{} bytes, sum {}", d.len(), s & 0xFFFF_FFFF);
        }
        "check" => return cmd_check(&mut fs),
        _ => return Err(USAGE.into()),
    }
    Ok(0)
}
