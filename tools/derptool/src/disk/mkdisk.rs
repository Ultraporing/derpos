//! Creates a GPT test disk: a FAT32 partition and an empty Linux partition (port of tools/mkdisk.py).
//!
//!     derptool mkdisk build/disk.img            create (refuses to overwrite)
//!     derptool mkdisk disk.img DEMO.ELF=file    ... with extra files
//!     derptool mkdisk --check build/disk.img    verify the FAT32 structure

use super::common::*;
use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom, Write};

pub const SECTOR: usize = 512;
pub const DISK_SECTORS: usize = 96 * 2048;
pub const FAT_START_LBA: usize = 2048;
pub const FAT_SECTORS_TOTAL: usize = 64 * 2048;
pub const LINUX_START: usize = FAT_START_LBA + FAT_SECTORS_TOTAL;
pub const RESERVED: usize = 32;
pub const FATS: usize = 2;
pub const FATSZ: usize = 1024;
pub const DATA: usize = RESERVED + FATS * FATSZ;
const LONG_NAME: &str = "A long file name.txt";

pub fn dirent(name: &[u8], attr: u8, cluster: u32, size: u32) -> [u8; 32] {
    let mut d = [0u8; 32];
    let n = name.len().min(11);
    d[..n].copy_from_slice(&name[..n]);
    d[11] = attr;
    p16(&mut d, 20, (cluster >> 16) as u16);
    p16(&mut d, 26, (cluster & 0xFFFF) as u16);
    p32(&mut d, 28, size);
    d
}

fn lfn(name: &str, short: &[u8]) -> Vec<u8> {
    let mut checksum = 0u32;
    for &b in short {
        checksum = (((checksum & 1) << 7) + (checksum >> 1) + b as u32) & 0xFF;
    }
    let mut chars: Vec<u16> = name.encode_utf16().collect();
    chars.push(0);
    while chars.len() % 13 != 0 {
        chars.push(0xFFFF);
    }
    let count = chars.len() / 13;
    let mut out: Vec<[u8; 32]> = Vec::new();
    for n in 0..count {
        let c = &chars[n * 13..n * 13 + 13];
        let seq = (n + 1) as u8 | if n == count - 1 { 0x40 } else { 0 };
        let mut e = [0u8; 32];
        e[0] = seq;
        for i in 0..5 {
            p16(&mut e, 1 + i * 2, c[i]);
        }
        e[11] = 0x0F;
        e[12] = 0;
        e[13] = checksum as u8;
        for i in 0..6 {
            p16(&mut e, 14 + i * 2, c[5 + i]);
        }
        p16(&mut e, 26, 0);
        p16(&mut e, 28, c[11]);
        p16(&mut e, 30, c[12]);
        out.push(e);
    }
    out.iter().rev().flat_map(|e| e.iter().copied()).collect()
}

/// Python's f"{s:<w.w}": truncate to w characters, pad with spaces to w.
fn fit(s: &str, w: usize) -> String {
    let t: String = s.chars().take(w).collect();
    format!("{t:<w$}")
}

/// The protective MBR and both GPT copies of a disk of `total` sectors: what goes to sector 0 and what goes to the
/// last 33 sectors. `parts`: (type, first sector, sectors, name).
pub fn gpt(total: usize, parts: &[(Uuid, usize, usize, &str)]) -> (Vec<u8>, Vec<u8>) {
    let mut entries = vec![0u8; 128 * 128];
    for (i, (kind, first, count, name)) in parts.iter().enumerate() {
        let e = &mut entries[i * 128..(i + 1) * 128];
        e[..16].copy_from_slice(&kind.bytes_le());
        e[16..32].copy_from_slice(&uuid4().bytes_le());
        p64(e, 32, *first as u64);
        p64(e, 40, (*first + *count - 1) as u64);
        for (n, unit) in name.encode_utf16().take(36).enumerate() {
            p16(e, 56 + n * 2, unit);
        }
    }
    let disk_id = uuid4().bytes_le();
    let header = |current: usize, backup: usize, table: usize| {
        GptHeader {
            current: current as u64,
            backup: backup as u64,
            first_usable: 34,
            last_usable: (total - 34) as u64,
            disk_guid: disk_id,
            table_lba: table as u64,
            entries_crc: crc32(&entries),
        }
        .bytes()
    };
    let mut head = vec![0u8; 34 * SECTOR];
    protective_mbr(&mut head[..SECTOR], (total - 1) as u32);
    put(&mut head, SECTOR, &header(1, total - 1, 2));
    put(&mut head, 2 * SECTOR, &entries);
    let mut tail = vec![0u8; 33 * SECTOR];
    put(&mut tail, 0, &entries);
    put(&mut tail, 32 * SECTOR, &header(total - 1, 1, total - 33));
    (head, tail)
}

/// The boot sector, its copy and the FS information sector of the FAT32 volume at `FAT_START_LBA`.
pub fn fat32_boot_sectors(img: &mut [u8]) {
    let base = FAT_START_LBA;
    let mut boot = [0u8; SECTOR];
    boot[0..11].copy_from_slice(b"\xeb\x58\x90DERPOS  ");
    p16(&mut boot, 11, SECTOR as u16);
    boot[13] = 1;
    p16(&mut boot, 14, RESERVED as u16);
    boot[16] = FATS as u8;
    p16(&mut boot, 17, 0);
    p16(&mut boot, 19, 0);
    boot[21] = 0xF8;
    p16(&mut boot, 22, 0);
    p16(&mut boot, 24, 63);
    p16(&mut boot, 26, 255);
    p32(&mut boot, 28, base as u32);
    p32(&mut boot, 32, FAT_SECTORS_TOTAL as u32);
    p32(&mut boot, 36, FATSZ as u32);
    p16(&mut boot, 40, 0);
    p16(&mut boot, 42, 0);
    p32(&mut boot, 44, 2);
    p16(&mut boot, 48, 1);
    p16(&mut boot, 50, 6);
    boot[64] = 0x80;
    boot[65] = 0;
    boot[66] = 0x29;
    p32(&mut boot, 67, 0x1234);
    boot[71..82].copy_from_slice(b"DERPTEST   ");
    boot[82..90].copy_from_slice(b"FAT32   ");
    boot[510] = 0x55;
    boot[511] = 0xAA;
    put(img, base * SECTOR, &boot);
    put(img, (base + 6) * SECTOR, &boot);
    let mut info = [0u8; SECTOR];
    p32(&mut info, 0, 0x41615252);
    p32(&mut info, 484, 0x61417272);
    p32(&mut info, 488, 0xFFFF_FFFF);
    p32(&mut info, 492, 0xFFFF_FFFF);
    info[510] = 0x55;
    info[511] = 0xAA;
    put(img, (base + 1) * SECTOR, &info);
}

pub fn create(path: &str, extra: &[(String, Vec<u8>)]) -> R<()> {
    let mut img = vec![0u8; DISK_SECTORS * SECTOR];
    let (head, tail) = gpt(
        DISK_SECTORS,
        &[
            (Uuid::parse(GPT_BASIC), FAT_START_LBA, FAT_SECTORS_TOTAL, ""),
            (Uuid::parse(GPT_LINUX), LINUX_START, 16 * 2048, ""),
        ],
    );
    put(&mut img, 0, &head);
    put(&mut img, (DISK_SECTORS - 33) * SECTOR, &tail);
    fat32_boot_sectors(&mut img);
    let base = FAT_START_LBA;

    let big: Vec<u8> = (0..300).flat_map(|i| format!("line {i:04}\n").into_bytes()).collect();
    let mut files: Vec<&[u8]> = vec![b"Hello from FAT32!\n", &big];
    files.extend(extra.iter().map(|(_, d)| d.as_slice()));
    let mut table = vec![0u8; FATSZ * SECTOR];
    p32(&mut table, 0, 0x0FFF_FFF8);
    p32(&mut table, 4, 0x0FFF_FFFF);
    p32(&mut table, 8, 0x0FFF_FFFF);
    let mut nxt = 3usize;
    let mut starts = Vec::new();
    for data in &files {
        let count = data.len().div_ceil(SECTOR);
        starts.push(nxt);
        for i in 0..count {
            let v = if i < count - 1 { (nxt + i + 1) as u32 } else { 0x0FFF_FFFF };
            p32(&mut table, (nxt + i) * 4, v);
            let chunk = &data[i * SECTOR..((i + 1) * SECTOR).min(data.len())];
            put(&mut img, (base + DATA + nxt + i - 2) * SECTOR, chunk);
        }
        nxt += count;
    }
    let short = b"ALONGF~1TXT";
    let mut root = Vec::new();
    root.extend(dirent(b"HELLO   TXT", 0x20, starts[0] as u32, files[0].len() as u32));
    root.extend(lfn(LONG_NAME, short));
    root.extend(dirent(short, 0x20, starts[1] as u32, big.len() as u32));
    for (i, (name, data)) in extra.iter().enumerate() {
        let upper = name.to_uppercase();
        let (stem, suffix) = match upper.split_once('.') {
            Some((a, b)) => (a.to_string(), b.to_string()),
            None => (upper.clone(), String::new()),
        };
        if stem.chars().count() > 8 || suffix.chars().count() > 3 || suffix.contains('.') {
            let number = format!("~{}", i + 2);
            let st: String = stem.replace('.', "").chars().take(8 - number.len()).collect();
            let su: String = suffix.replace('.', "").chars().take(3).collect();
            let short = format!("{}{su:<3}", fit(&format!("{st}{number}"), 8)).into_bytes();
            root.extend(lfn(name, &short));
            root.extend(dirent(&short, 0x20, starts[2 + i] as u32, data.len() as u32));
        } else {
            let short = format!("{}{}", fit(&stem, 8), fit(&suffix, 3)).into_bytes();
            root.extend(dirent(&short, 0x20, starts[2 + i] as u32, data.len() as u32));
        }
    }
    // the root directory starts at cluster 2 and goes on after the files
    let mut cluster = 2;
    for (n, part) in root.chunks(SECTOR).enumerate() {
        if n > 0 {
            p32(&mut table, cluster * 4, nxt as u32);
            p32(&mut table, nxt * 4, 0x0FFF_FFFF);
            cluster = nxt;
            nxt += 1;
        }
        put(&mut img, (base + DATA + cluster - 2) * SECTOR, part);
    }
    for f in 0..FATS {
        put(&mut img, (base + RESERVED + f * FATSZ) * SECTOR, &table);
    }
    let mut f =
        io(std::fs::OpenOptions::new().write(true).create_new(true).open(path)).map_err(|e| format!("{path}: {e}"))?;
    io(f.write_all(&img))?;
    println!("created {path}");
    Ok(())
}

fn check(path: &str) -> R<i32> {
    let mut f = io(std::fs::File::open(path)).map_err(|e| format!("{path}: {e}"))?;
    io(f.seek(SeekFrom::Start((FAT_START_LBA * SECTOR) as u64)))?;
    let mut vol = vec![0u8; FAT_SECTORS_TOTAL * SECTOR];
    io(f.read_exact(&mut vol))?;
    let fats: Vec<&[u8]> =
        (0..2).map(|i| &vol[(RESERVED + i * FATSZ) * SECTOR..(RESERVED + (i + 1) * FATSZ) * SECTOR]).collect();
    let fat: Vec<u32> = (0..FATSZ * 128).map(|i| g32(fats[0], i * 4) & 0x0FFF_FFFF).collect();
    let mut c = Checker { vol: &vol, fat: &fat, errors: Vec::new(), used: HashSet::new() };
    if fats[0] != fats[1] {
        c.errors.push("FAT copies differ".into());
    }
    let root = c.chain(2);
    c.walk(&root, "/");
    let lost: Vec<usize> = (2..fat.len()).filter(|&c2| fat[c2] != 0 && !c.used.contains(&(c2 as u32))).collect();
    if !lost.is_empty() {
        c.errors.push(format!("lost clusters: {}", list_repr(&lost[..lost.len().min(10)])));
    }
    if c.errors.is_empty() {
        println!("FAT32 check: OK");
    } else {
        println!("FAT32 check: {}", str_list_repr(&c.errors));
    }
    Ok(if c.errors.is_empty() { 0 } else { 1 })
}

struct Checker<'a> {
    vol: &'a [u8],
    fat: &'a [u32],
    errors: Vec<String>,
    used: HashSet<u32>,
}

impl Checker<'_> {
    fn chain(&mut self, start: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut c = start;
        while (2..0x0FFF_FFF8).contains(&c) {
            if self.used.contains(&c) {
                self.errors.push(format!("cluster {c} cross-linked"));
                break;
            }
            let Some(&next) = self.fat.get(c as usize) else {
                self.errors.push(format!("cluster {c} outside the FAT"));
                return out;
            };
            self.used.insert(c);
            out.push(c);
            c = next;
        }
        if !out.is_empty() && c < 0x0FFF_FFF8 {
            self.errors.push("chain ends badly".into());
        }
        out
    }

    fn data(&self, clusters: &[u32]) -> Vec<u8> {
        let mut out = Vec::new();
        for &c in clusters {
            let a = (DATA + c as usize - 2) * SECTOR;
            let b = (DATA + c as usize - 1) * SECTOR;
            if a < self.vol.len() {
                out.extend_from_slice(&self.vol[a..b.min(self.vol.len())]);
            }
        }
        out
    }

    fn walk(&mut self, clusters: &[u32], prefix: &str) {
        let raw = self.data(clusters);
        for e in raw.chunks_exact(32) {
            if e[0] == 0 {
                break;
            }
            if e[0] == 0xE5 || e[11] == 0x0F || e[0] == b'.' {
                continue;
            }
            let name = format!(
                "{prefix}{}.{}",
                String::from_utf8_lossy(&e[..8]).trim_end(),
                String::from_utf8_lossy(&e[8..11]).trim_end()
            );
            let first = (g16(e, 20) as u32) << 16 | g16(e, 26) as u32;
            let size = g32(e, 28) as usize;
            let c = self.chain(first);
            if e[11] & 0x10 != 0 {
                println!("  dir  {name}");
                self.walk(&c, &format!("{name}/"));
            } else {
                if c.len() != size.div_ceil(SECTOR) {
                    self.errors.push(format!("{name}: size {size} but {} clusters", c.len()));
                }
                let d = self.data(&c);
                let shown = &d[..size.min(d.len()).min(40)];
                println!("  file {name} {size} {}", bytes_repr(shown));
            }
        }
    }
}

pub fn run(args: &[String]) -> R<i32> {
    if args.is_empty() {
        return Err("usage: mkdisk <img> [NAME=file ...] | mkdisk --check <img>".into());
    }
    if args[0] == "--check" {
        let p = args.get(1).ok_or("usage: mkdisk --check <img>")?;
        return check(p);
    }
    let mut extra = Vec::new();
    for a in &args[1..] {
        let (name, source) = a.split_once('=').ok_or_else(|| format!("{a}: expected NAME=file"))?;
        extra.push((name.to_string(), read_file(source)?));
    }
    create(&args[0], &extra)?;
    Ok(0)
}
