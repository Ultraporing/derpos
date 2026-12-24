//! Writes a small ext4 filesystem into partition 2 of a disk made by mkdisk (port of tools/mkext4.py).
//!
//!     derptool mkext4 build/disk.img [--linux] [--journal]
//!
//! `--linux` adds what makes it an installed Linux for `lsos` and `guest`: `etc/os-release` and an `etc/fstab` that
//! mounts the FAT32 volume of mkdisk as `/boot`.
//!
//! `--journal` adds an empty jbd2 journal of 1024 blocks (inode 8), as `mke2fs -j` would.
//!
//! Test helper only: written from the same documentation as the ext4 driver, so a test with it proves
//! self-consistency, not compatibility. Layout: 4 KiB blocks, one group, 64bit + extents + flex_bg,
//! 64-byte descriptors, 256-byte inodes, no checksums.

use super::common::*;
use super::mkdisk::{LINUX_START, SECTOR};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};

const PART_START: usize = LINUX_START;
const PART_SECTORS: usize = 16 * 2048;
const BS: usize = 4096;
const BLOCKS: usize = PART_SECTORS * SECTOR / BS;
const INODES: usize = 512;
const INODE_SIZE: usize = 256;
const TABLE: usize = 4;
const FIRST_DATA: usize = 40;
const JOURNAL_INODE: usize = 8;
const JOURNAL_BLOCKS: usize = 1024;

struct Fs {
    img: Vec<u8>,
    inodes: BTreeMap<usize, Vec<u8>>,
    next_block: usize,
    next_inode: usize,
}

fn extent_header(entries: u16, depth: u16, maximum: u16) -> Vec<u8> {
    let mut h = vec![0u8; 12];
    p16(&mut h, 0, 0xF30A);
    p16(&mut h, 2, entries);
    p16(&mut h, 4, maximum);
    p16(&mut h, 6, depth);
    h
}

fn leaf(lblock: u32, length: u16, start: usize) -> Vec<u8> {
    let mut l = vec![0u8; 12];
    p32(&mut l, 0, lblock);
    p16(&mut l, 4, length);
    p16(&mut l, 6, (start >> 32) as u16);
    p32(&mut l, 8, (start & 0xFFFF_FFFF) as u32);
    l
}

fn inode(mode: u16, size: usize, i_block: &[u8], flags: u32, links: u16) -> Vec<u8> {
    let mut raw = vec![0u8; INODE_SIZE];
    p16(&mut raw, 0, mode);
    p16(&mut raw, 2, 0);
    p32(&mut raw, 4, (size & 0xFFFF_FFFF) as u32);
    p16(&mut raw, 0x1A, links);
    p32(&mut raw, 0x20, flags);
    put(&mut raw, 0x28, i_block);
    // 512 byte units; Linux refuses a root folder without blocks. A short link lies in i_block itself.
    if mode & 0o170000 != 0o120000 {
        p32(&mut raw, 0x1C, (size.div_ceil(BS) * (BS / 512)) as u32);
    }
    p32(&mut raw, 0x6C, (size >> 32) as u32);
    p16(&mut raw, 0x80, 32);
    raw
}

/// Directory entries (inode, type, name) split into 4 KiB blocks.
fn dir_data(entries: &[(usize, u8, Vec<u8>)]) -> Vec<u8> {
    let rec_len = |n: usize| (8 + n + 3) & !3;
    let mut blocks: Vec<Vec<&(usize, u8, Vec<u8>)>> = Vec::new();
    let mut cur: Vec<&(usize, u8, Vec<u8>)> = Vec::new();
    for e in entries {
        let need = rec_len(e.2.len());
        if cur.iter().map(|x| rec_len(x.2.len())).sum::<usize>() + need > BS {
            blocks.push(std::mem::take(&mut cur));
        }
        cur.push(e);
    }
    blocks.push(cur);
    let mut out = Vec::new();
    for blk in blocks {
        let mut data: Vec<u8> = Vec::new();
        for (i, (ino, typ, name)) in blk.iter().enumerate() {
            let mut rec = rec_len(name.len());
            if i == blk.len() - 1 {
                rec = BS - data.len();
            }
            let mut head = [0u8; 8];
            p32(&mut head, 0, *ino as u32);
            p16(&mut head, 4, rec as u16);
            head[6] = name.len() as u8;
            head[7] = *typ;
            data.extend_from_slice(&head);
            data.extend_from_slice(name);
            data.resize(data.len() + rec - 8 - name.len(), 0);
        }
        out.extend(data);
    }
    out
}

impl Fs {
    fn alloc(&mut self, n: usize) -> usize {
        let b = self.next_block;
        self.next_block += n;
        b
    }

    fn put_block(&mut self, b: usize, data: &[u8]) {
        put(&mut self.img, b * BS, data);
    }

    fn new_ino(&mut self) -> usize {
        let n = self.next_inode;
        self.next_inode += 1;
        n
    }

    /// Stores data in `pieces` separate runs (gaps between them) and returns i_block.
    fn file_extents(&mut self, data: &[u8], pieces: usize) -> Vec<u8> {
        let nblocks = data.len().div_ceil(BS);
        let mut runs: Vec<Vec<u8>> = Vec::new();
        let mut lb = 0;
        let per = 1.max(nblocks.div_ceil(pieces));
        while lb < nblocks {
            let n = per.min(nblocks - lb);
            let start = self.alloc(n + 1);
            for i in 0..n {
                let chunk = &data[(lb + i) * BS..((lb + i + 1) * BS).min(data.len())];
                self.put_block(start + i, chunk);
            }
            runs.push(leaf(lb as u32, n as u16, start));
            lb += n;
        }
        if runs.len() <= 4 {
            let mut v = extent_header(runs.len() as u16, 0, 4);
            v.extend(runs.concat());
            return v;
        }
        let node = self.alloc(1);
        let mut nodedata = extent_header(runs.len() as u16, 0, ((BS - 12) / 12) as u16);
        nodedata.extend(runs.concat());
        self.put_block(node, &nodedata);
        let mut v = extent_header(1, 1, 4);
        let mut idx = [0u8; 12];
        p32(&mut idx, 4, node as u32);
        v.extend_from_slice(&idx);
        v
    }

    /// Legacy ext2/3 block map with a single indirect block.
    fn file_blockmap(&mut self, data: &[u8]) -> Vec<u8> {
        let nblocks = data.len().div_ceil(BS);
        let mut blocks = Vec::new();
        for i in 0..nblocks {
            let b = self.alloc(1);
            self.put_block(b, &data[i * BS..((i + 1) * BS).min(data.len())]);
            blocks.push(b);
        }
        let mut ptrs = [0u32; 15];
        for i in 0..12.min(nblocks) {
            ptrs[i] = blocks[i] as u32;
        }
        if nblocks > 12 {
            let ind = self.alloc(1);
            let v: Vec<u8> = blocks[12..].iter().flat_map(|&b| (b as u32).to_le_bytes()).collect();
            self.put_block(ind, &v);
            ptrs[12] = ind as u32;
        }
        ptrs.iter().flat_map(|p| p.to_le_bytes()).collect()
    }

    fn add_file(&mut self, data: &[u8], pieces: usize, blockmap: bool) -> usize {
        let ino = self.new_ino();
        let raw = if blockmap {
            let ib = self.file_blockmap(data);
            inode(0o100644, data.len(), &ib, 0, 1)
        } else {
            let ib = self.file_extents(data, pieces);
            inode(0o100644, data.len(), &ib, 0x80000, 1)
        };
        self.inodes.insert(ino, raw);
        ino
    }

    /// An empty journal: its superblock (version 2, no features) and nothing in the log.
    fn add_journal(&mut self) {
        let start = self.alloc(JOURNAL_BLOCKS);
        let mut head = vec![0u8; BS];
        let fields = [(0, 0xC03B_3998), (4, 4), (0x0C, BS), (0x10, JOURNAL_BLOCKS), (0x14, 1), (0x18, 1), (0x40, 1)];
        for (at, value) in fields {
            put(&mut head, at, &(value as u32).to_be_bytes());
        }
        self.put_block(start, &head);
        let mut map = extent_header(1, 0, 4);
        map.extend(leaf(0, JOURNAL_BLOCKS as u16, start));
        self.inodes.insert(JOURNAL_INODE, inode(0o100600, JOURNAL_BLOCKS * BS, &map, 0x80000, 1));
    }

    fn add_dir(&mut self, ino: usize, parent: usize, children: Vec<(usize, u8, Vec<u8>)>) {
        let mut entries = vec![(ino, 2u8, b".".to_vec()), (parent, 2u8, b"..".to_vec())];
        entries.extend(children);
        let data = dir_data(&entries);
        let ib = self.file_extents(&data, 1);
        self.inodes.insert(ino, inode(0o40755, data.len(), &ib, 0x80000, 2));
    }
}

pub fn run(args: &[String]) -> R<i32> {
    let path = args.first().ok_or("usage: mkext4 <img>")?;
    let mut f =
        io(std::fs::OpenOptions::new().read(true).write(true).open(path)).map_err(|e| format!("{path}: {e}"))?;
    io(f.seek(SeekFrom::Start((PART_START * SECTOR) as u64)))?;
    let mut probe = [0u8; 4];
    let got = io(f.read(&mut probe))?;
    if got == 0 {
        return Err("disk too small".into());
    }

    let mut fs = Fs { img: vec![0u8; BLOCKS * BS], inodes: BTreeMap::new(), next_block: FIRST_DATA, next_inode: 12 };
    let hello = fs.add_file(b"Hello from ext4!\n", 1, false);
    let deep = fs.add_file(b"deep file\n", 1, false);
    let big: Vec<u8> = (0..5 * 65536 + 123usize).map(|i| ((i * 7 + i / 4096) & 0xFF) as u8).collect();
    let big_ino = fs.add_file(&big, 6, false);
    let legacy_data: Vec<u8> = (0..5000).flat_map(|i| format!("legacy {i:05}\n").into_bytes()).collect();
    let legacy = fs.add_file(&legacy_data, 1, true);
    let umlaut = fs.add_file("Grüße aus ext4\n".as_bytes(), 1, false);
    let empty = fs.add_file(b"", 1, false);
    let link = fs.new_ino();
    let target = b"dir/sub/deep.txt";
    fs.inodes.insert(link, inode(0o120777, target.len(), target, 0, 1));

    let many = fs.new_ino();
    let sub = fs.new_ino();
    let d = fs.new_ino();
    let mut files = Vec::new();
    for i in 0..300 {
        let ino = fs.add_file(format!("file {i}\n").as_bytes(), 1, false);
        files.push((ino, 1u8, format!("f{i:03}.txt").into_bytes()));
    }
    fs.add_dir(many, 2, files);
    fs.add_dir(sub, d, vec![(deep, 1, b"deep.txt".to_vec())]);
    fs.add_dir(d, 2, vec![(sub, 2, b"sub".to_vec())]);
    let linux = args.iter().any(|a| a == "--linux");
    let journal = args.iter().any(|a| a == "--journal");
    // Writers (Linux, DerpOS) need the counts of the group to be right.
    let counts = linux || journal;
    let mut extra = Vec::new();
    if linux {
        let etc = fs.new_ino();
        let release = fs.add_file(b"PRETTY_NAME=\"Guest Test Linux\"\n", 1, false);
        let fstab = fs.add_file(b"LABEL=DERPTEST /boot vfat defaults 0 0\n", 1, false);
        fs.add_dir(etc, 2, vec![(release, 1, b"os-release".to_vec()), (fstab, 1, b"fstab".to_vec())]);
        extra.push((etc, 2, b"etc".to_vec()));
    }
    let mut root = vec![
        (hello, 1, b"hello.txt".to_vec()),
        (d, 2, b"dir".to_vec()),
        (big_ino, 1, b"big.bin".to_vec()),
        (legacy, 1, b"legacy.txt".to_vec()),
        (umlaut, 1, "Grüße.txt".as_bytes().to_vec()),
        (empty, 1, b"empty".to_vec()),
        (link, 7, b"link".to_vec()),
        (many, 2, b"many".to_vec()),
        (hello, 1, b"A long name with spaces.txt".to_vec()),
    ];
    root.extend(extra);
    fs.add_dir(2, 2, root);
    if journal {
        fs.add_journal();
    }
    if fs.next_inode > INODES || fs.next_block > BLOCKS {
        return Err("filesystem full".into());
    }

    let inodes = std::mem::take(&mut fs.inodes);
    for (ino, raw) in &inodes {
        let off = TABLE * BS + (ino - 1) * INODE_SIZE;
        put(&mut fs.img, off, raw);
    }

    let mut sb = [0u8; 1024];
    p32(&mut sb, 0x00, INODES as u32);
    p32(&mut sb, 0x04, BLOCKS as u32);
    p32(&mut sb, 0x08, 0);
    p32(&mut sb, 0x0C, (BLOCKS - fs.next_block) as u32);
    p32(&mut sb, 0x10, (INODES - fs.next_inode) as u32);
    p32(&mut sb, 0x14, 0);
    p32(&mut sb, 0x18, 2);
    p32(&mut sb, 0x1C, 2);
    p32(&mut sb, 0x20, 32768);
    p32(&mut sb, 0x24, 32768);
    p32(&mut sb, 0x28, INODES as u32);
    p16(&mut sb, 0x38, 0xEF53);
    p16(&mut sb, 0x3A, 1);
    p16(&mut sb, 0x3C, 1);
    p32(&mut sb, 0x4C, 1);
    p32(&mut sb, 0x54, 11);
    p16(&mut sb, 0x58, INODE_SIZE as u16);
    p32(&mut sb, 0x5C, if journal { 0x4 } else { 0 });
    p32(&mut sb, 0xE0, if journal { JOURNAL_INODE as u32 } else { 0 });
    p32(&mut sb, 0x60, 0x2C2);
    p32(&mut sb, 0x64, 0x1);
    p16(&mut sb, 0xFE, 64);
    put(&mut fs.img, 1024, &sb);

    let mut gd = [0u8; 64];
    p32(&mut gd, 0, 2);
    p32(&mut gd, 4, 3);
    p32(&mut gd, 8, TABLE as u32);
    // Linux allocates by these counts (the other users of this image expect none, DerpOS goes by the bitmaps)
    if counts {
        p16(&mut gd, 0x0C, (BLOCKS - fs.next_block) as u16);
        p16(&mut gd, 0x0E, (INODES - (fs.next_inode - 1)) as u16);
    }
    fs.put_block(1, &gd);
    let mut bitmap = vec![0u8; BS];
    for b in 0..fs.next_block {
        bitmap[b / 8] |= 1 << (b % 8);
    }
    // the bits behind the last block and inode count as used; Linux checks that
    let pad = |map: &mut [u8], from: usize| (from..BS * 8).for_each(|b| map[b / 8] |= 1 << (b % 8));
    if counts {
        pad(&mut bitmap, BLOCKS);
    }
    fs.put_block(2, &bitmap);
    let mut ibitmap = vec![0u8; BS];
    for i in 0..fs.next_inode - 1 {
        ibitmap[i / 8] |= 1 << (i % 8);
    }
    if counts {
        pad(&mut ibitmap, INODES);
    }
    fs.put_block(3, &ibitmap);

    io(f.seek(SeekFrom::Start((PART_START * SECTOR) as u64)))?;
    io(f.write_all(&fs.img))?;
    let sum: u64 = big.iter().map(|&b| b as u64).sum();
    println!("ext4 written; big.bin sum {} legacy.txt size {}", sum & 0xFFFF_FFFF, 12 * 5000);
    Ok(0)
}
