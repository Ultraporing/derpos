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

use super::common::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};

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

/// Packs sorted items into full leaves.
fn build_leaves(items: &[Item]) -> Vec<&[Item]> {
    let mut leaves = Vec::new();
    let (mut start, mut used) = (0, 0);
    for (i, it) in items.iter().enumerate() {
        let size = 18 + it.2.len();
        if used + size > BS - 32 {
            leaves.push(&items[start..i]);
            start = i;
            used = 0;
        }
        used += size;
    }
    leaves.push(&items[start..]);
    leaves
}

struct Builder {
    items: Vec<Item>,
    oid: u64,
    dirs: HashMap<String, u64>,
}

impl Builder {
    fn inode(&mut self, o: u64, kind: u16, size: u64, parent: u64) {
        let mut v = vec![0u8; 48];
        p16(&mut v, 0, kind);
        p16(&mut v, 2, 0);
        p32(&mut v, 4, 1);
        p64(&mut v, 8, size);
        p64(&mut v, 16, parent);
        p64(&mut v, 24, 0);
        p64(&mut v, 32, 0);
        p64(&mut v, 40, 1);
        self.items.push((o, key_x(INODE, 0), v));
    }

    fn dirent(&mut self, d: u64, name: &str, child: u64, kind: u8) -> R<()> {
        let nm = name.as_bytes();
        let h = fnv(nm);
        let base = key_x(DIRENT, 0) as i128;
        let taken: HashSet<u64> = self
            .items
            .iter()
            .filter(|(o, x, _)| *o == d && (h as i128) <= *x as i128 - base && (*x as i128 - base) < h as i128 + 8)
            .map(|(_, x, _)| *x)
            .collect();
        let p = (0..8u64).find(|&i| !taken.contains(&key_x(DIRENT, h + i))).ok_or("no free dirent slot")?;
        let mut v = vec![0u8; 10];
        p64(&mut v, 0, child);
        v[8] = kind;
        v[9] = nm.len() as u8;
        v.extend_from_slice(nm);
        self.items.push((d, key_x(DIRENT, h + p), v));
        Ok(())
    }

    fn mkdirs(&mut self, path: &str) -> R<u64> {
        if let Some(&o) = self.dirs.get(path) {
            return Ok(o);
        }
        let (parent, name) = path.rsplit_once('/').ok_or_else(|| format!("{path}: not an absolute path"))?;
        let pd = self.mkdirs(if parent.is_empty() { "/" } else { parent })?;
        let o = self.oid;
        self.oid += 1;
        self.inode(o, 2, 0, pd);
        self.dirent(pd, name, o, 2)?;
        self.dirs.insert(path.to_string(), o);
        Ok(o)
    }
}

fn fmt(img: &mut Image, label: &str, adds: &[String], set_type: bool) -> R<()> {
    let total = (img.sectors - 1) / 8;
    let nb = total.div_ceil(BITS);
    let fixed = 16 + 2 * nb;
    if total < fixed + 32 {
        return Err("partition too small".into());
    }
    if set_type {
        img.set_type()?;
    }
    let mut used: BTreeSet<u64> = (0..fixed).collect();
    let mut nxt = fixed;
    let mut alloc = |n: u64| -> R<u64> {
        let s = nxt;
        nxt += n;
        if nxt > total {
            return Err("disk full".to_string());
        }
        used.extend(s..s + n);
        Ok(s)
    };

    let mut b = Builder { items: Vec::new(), oid: ROOT + 1, dirs: HashMap::from([("/".to_string(), ROOT)]) };
    b.inode(ROOT, 2, 0, ROOT);
    for spec in adds {
        let (host, dest) = spec.split_once('=').ok_or_else(|| format!("{spec}: expected HOSTFILE=/path"))?;
        let data = read_file(host)?;
        let (parent, name) = dest.rsplit_once('/').ok_or_else(|| format!("{dest}: not an absolute path"))?;
        let pd = b.mkdirs(if parent.is_empty() { "/" } else { parent })?;
        let o = b.oid;
        b.oid += 1;
        b.inode(o, 1, data.len() as u64, pd);
        b.dirent(pd, name, o, 1)?;
        if 0 < data.len() && data.len() <= INLINE_MAX {
            b.items.push((o, key_x(INLINE, 0), data.clone()));
        }
        let mut off = 0usize;
        while data.len() > INLINE_MAX && off < data.len() {
            let n = MAX_EXTENT.min((data.len() - off).div_ceil(BS));
            let mut chunk = data[off..(off + n * BS).min(data.len())].to_vec();
            chunk.resize(n * BS, 0);
            let s = alloc(n as u64)?;
            img.write(s, &chunk)?;
            let mut v = vec![0u8; 16];
            p64(&mut v, 0, s);
            p32(&mut v, 8, n as u32);
            p32(&mut v, 12, crc32c(&chunk));
            b.items.push((o, key_x(EXTENT, off as u64), v));
            off += n * BS;
        }
    }
    let mut items = std::mem::take(&mut b.items);
    items.sort_by_key(|it| (it.0, it.1));

    // Bulk-load the tree bottom-up.
    let mut level_nodes: Vec<((u64, u64), u64)> = Vec::new();
    for leaf in build_leaves(&items) {
        let mut blk_data = vec![0u8; BS];
        let mut pos = 32;
        for (o, x, v) in leaf {
            p64(&mut blk_data, pos, *o);
            p64(&mut blk_data, pos + 8, *x);
            p16(&mut blk_data, pos + 16, v.len() as u16);
            put(&mut blk_data, pos + 18, v);
            pos += 18 + v.len();
        }
        let blk = alloc(1)?;
        seal(&mut blk_data, blk, 1, T_NODE, 0, leaf.len() as u16);
        img.write(blk, &blk_data)?;
        level_nodes.push((if leaf.is_empty() { (0, 0) } else { (leaf[0].0, leaf[0].1) }, blk));
    }
    let (mut level, mut height) = (0u8, 1u32);
    while level_nodes.len() > 1 {
        level += 1;
        height += 1;
        let mut up = Vec::new();
        for group in level_nodes.chunks(MAX_PTRS) {
            let mut blk_data = vec![0u8; BS];
            for (j, ((o, x), child)) in group.iter().enumerate() {
                let p = 32 + j * 32;
                p64(&mut blk_data, p, *o);
                p64(&mut blk_data, p + 8, *x);
                p64(&mut blk_data, p + 16, *child);
                p64(&mut blk_data, p + 24, 1);
            }
            let blk = alloc(1)?;
            seal(&mut blk_data, blk, 1, T_NODE, level, group.len() as u16);
            img.write(blk, &blk_data)?;
            up.push((group[0].0, blk));
        }
        level_nodes = up;
    }
    let root = level_nodes[0].1;

    let mut bits = vec![0u8; nb as usize * (BS - 32)];
    for &blk in &used {
        bits[blk as usize / 8] |= 1 << (blk % 8);
    }
    let mut crcs = Vec::new();
    for i in 0..nb as usize {
        let mut blk_data = vec![0u8; BS];
        blk_data[32..].copy_from_slice(&bits[i * (BS - 32)..(i + 1) * (BS - 32)]);
        seal(&mut blk_data, 16 + i as u64, 1, T_BITMAP, 0, 0);
        img.write(16 + i as u64, &blk_data)?;
        crcs.push(g32(&blk_data, 4));
    }
    let summary = crc32c(&crcs.iter().flat_map(|c| c.to_le_bytes()).collect::<Vec<u8>>());

    img.write(0, &vec![0u8; 16 * BS])?;
    io(img.f.seek(SeekFrom::Start((img.start + img.sectors - 1) * 512)))?;
    io(img.f.write_all(&[0u8; 512]))?;
    let mut sb = vec![0u8; BS];
    put(&mut sb, 32, FS_MAGIC);
    p32(&mut sb, 40, 1);
    p32(&mut sb, 44, BS as u32);
    p64(&mut sb, 48, total);
    p64(&mut sb, 56, 16);
    p64(&mut sb, 64, 16 + nb);
    p32(&mut sb, 72, nb as u32);
    p32(&mut sb, 76, 0);
    p64(&mut sb, 80, root);
    p64(&mut sb, 88, 1);
    p32(&mut sb, 96, height);
    p32(&mut sb, 100, summary);
    p64(&mut sb, 104, b.oid);
    p64(&mut sb, 112, used.len() as u64);
    put(&mut sb, 120, &uuid4().0);
    let lb = label.as_bytes();
    put(&mut sb, 136, &lb[..lb.len().min(32)]);
    seal(&mut sb, 1, 1, T_SUPER, 0, 0);
    img.write(1, &sb)?;
    println!(
        "formatted d?p{}: {total} blocks, {} items, height {height}, {} blocks used",
        img.part,
        items.len(),
        used.len()
    );
    Ok(())
}

// ---------------------------------------------------------------- reading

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

type Bound = Option<(u64, u64)>;

impl Fs {
    fn new(mut img: Image) -> R<Fs> {
        let mut sbs = Vec::new();
        for slot in 0..2u64 {
            let raw = img.read(1 + slot, 1)?;
            if g32(&raw, 0) != MAGIC {
                continue;
            }
            let r = match verify(&raw, 1 + slot, T_SUPER) {
                Ok(r) => r,
                Err(e) => {
                    println!("superblock slot {slot}: {e}");
                    continue;
                }
            };
            let magic = &raw[32..40];
            let version = g32(&raw, 40);
            let bs = g32(&raw, 44);
            let sb = Sb {
                gen_: r.0,
                total: g64(&raw, 48),
                area: (g64(&raw, 56), g64(&raw, 64)),
                nb: g32(&raw, 72) as u64,
                slot: g32(&raw, 76) as u64,
                root: g64(&raw, 80),
                root_gen: g64(&raw, 88),
                height: g32(&raw, 96),
                summary: g32(&raw, 100),
                next_oid: g64(&raw, 104),
                used: g64(&raw, 112),
            };
            let nb = sb.total.div_ceil(BITS);
            if magic != FS_MAGIC
                || version != 1
                || bs != BS as u32
                || sb.slot != slot
                || sb.total > (img.sectors - 1) / 8
                || sb.nb != nb
                || sb.area != (16, 16 + nb)
                || !(1..=MAX_HEIGHT).contains(&sb.height)
            {
                println!("superblock slot {slot}: bad fields");
                continue;
            }
            sbs.push(sb);
        }
        if sbs.is_empty() {
            return Err("no valid DerpFS superblock".into());
        }
        sbs.sort_by_key(|s| std::cmp::Reverse(s.gen_));
        let sb = sbs[0].clone();
        Ok(Fs { img, sbs, sb })
    }

    fn node(&mut self, blk: u64, gen_: u64, level: u8) -> R<(Vec<u8>, u16)> {
        let raw = self.img.read(blk, 1)?;
        let r = verify(&raw, blk, T_NODE).map_err(|e| format!("node {blk}: {e}"))?;
        if r.0 != gen_ || r.1 != level {
            return Err(format!("node {blk}: gen/level {}/{}, expected {gen_}/{level}", r.0, r.1));
        }
        Ok((raw, r.2))
    }

    fn walk(
        &mut self,
        blk: u64,
        gen_: u64,
        level: u8,
        lo: Bound,
        hi: Bound,
        depth: u32,
        out: &mut Vec<Item>,
        visit: &mut dyn FnMut(u64, u8),
    ) -> R<()> {
        let (raw, n) = self.node(blk, gen_, level)?;
        let n = n as usize;
        if gen_ > self.sb.gen_ {
            return Err(format!("node {blk}: generation {gen_} newer than superblock"));
        }
        visit(blk, level);
        let outside = |k: (u64, u64)| lo.is_some_and(|l| k < l) || hi.is_some_and(|h| k >= h);
        if level == 0 {
            let mut pos = 32usize;
            let mut prev: Option<(u64, u64)> = None;
            for _ in 0..n {
                if pos + 18 > BS {
                    return Err(format!("leaf {blk}: record past end"));
                }
                let (o, x, ln) = (g64(&raw, pos), g64(&raw, pos + 8), g16(&raw, pos + 16) as usize);
                if ln > MAX_VALUE || pos + 18 + ln > BS {
                    return Err(format!("leaf {blk}: bad value length"));
                }
                let k = (o, x);
                if prev.is_some_and(|p| k <= p) {
                    return Err(format!("leaf {blk}: keys out of order"));
                }
                if outside(k) {
                    return Err(format!("leaf {blk}: key {k:?} outside parent bounds"));
                }
                prev = Some(k);
                out.push((o, x, raw[pos + 18..pos + 18 + ln].to_vec()));
                pos += 18 + ln;
            }
            if n == 0 && depth > 0 {
                return Err(format!("leaf {blk}: empty non-root leaf"));
            }
            return Ok(());
        }
        if !(1..=MAX_PTRS).contains(&n) {
            return Err(format!("node {blk}: {n} entries"));
        }
        let ents: Vec<(u64, u64, u64, u64)> = (0..n)
            .map(|i| (g64(&raw, 32 + i * 32), g64(&raw, 40 + i * 32), g64(&raw, 48 + i * 32), g64(&raw, 56 + i * 32)))
            .collect();
        for (i, &(o, x, child, cgen)) in ents.iter().enumerate() {
            let k = (o, x);
            if i > 0 && k <= (ents[i - 1].0, ents[i - 1].1) {
                return Err(format!("node {blk}: keys out of order"));
            }
            if outside(k) {
                return Err(format!("node {blk}: key outside parent bounds"));
            }
            let nhi = if i + 1 < n { Some((ents[i + 1].0, ents[i + 1].1)) } else { hi };
            self.walk(child, cgen, level - 1, Some(k), nhi, depth + 1, out, visit)?;
        }
        Ok(())
    }

    /// All (oid, x, value) in order, checking the tree structure.
    fn items(&mut self, visit: &mut dyn FnMut(u64, u8)) -> R<Vec<Item>> {
        let mut out = Vec::new();
        let (root, root_gen, height) = (self.sb.root, self.sb.root_gen, self.sb.height);
        self.walk(root, root_gen, (height - 1) as u8, None, None, 0, &mut out, visit)?;
        Ok(out)
    }

    fn tables(&mut self) -> R<Tables> {
        let mut t = Tables { inodes: BTreeMap::new(), dirents: BTreeMap::new(), data: BTreeMap::new() };
        for (o, x, v) in self.items(&mut |_, _| {})? {
            let (ty, off) = (x >> 56, x & ((1 << 56) - 1));
            match ty {
                INODE => {
                    if v.len() != 48 {
                        return Err(format!("oid {o}: inode length {}", v.len()));
                    }
                    t.inodes.insert(o, Inode { kind: g16(&v, 0), size: g64(&v, 8), parent: g64(&v, 16) });
                }
                DIRENT => {
                    if v.len() < 10 {
                        return Err(format!("oid {o}: dirent length {}", v.len()));
                    }
                    let n = v[9] as usize;
                    let name = v[10..(10 + n).min(v.len())].to_vec();
                    t.dirents.entry(o).or_default().push(Dent {
                        name,
                        child: g64(&v, 0),
                        kind: v[8],
                        off,
                        exact: v.len() == 10 + n,
                    });
                }
                INLINE | EXTENT => t.data.entry(o).or_default().push((ty, off, v)),
                _ => {}
            }
        }
        Ok(t)
    }

    fn content(
        &mut self,
        oid: u64,
        size: u64,
        data: &BTreeMap<u64, Vec<(u64, u64, Vec<u8>)>>,
    ) -> R<(Vec<u8>, Vec<u64>)> {
        let size = size as usize;
        let mut buf = vec![0u8; size.div_ceil(BS) * BS];
        let mut blocks = Vec::new();
        let mut end = 0usize;
        for (t, off, v) in data.get(&oid).map(|x| x.as_slice()).unwrap_or(&[]) {
            let off = *off as usize;
            if *t == INLINE {
                if v.len() != size || size > INLINE_MAX {
                    return Err(format!("oid {oid}: inline length {} vs size {size}", v.len()));
                }
                buf[..size].copy_from_slice(v);
                end = buf.len();
                continue;
            }
            if v.len() != 16 {
                return Err(format!("oid {oid}: extent record length {}", v.len()));
            }
            let (blk, n, crc) = (g64(v, 0), g32(v, 8) as usize, g32(v, 12));
            if off % BS != 0 || off != end || !(1..=MAX_EXTENT).contains(&n) || off + n * BS > buf.len() {
                return Err(format!("oid {oid}: bad extent at {off} ({n} blocks)"));
            }
            let raw = self.img.read(blk, n as u64)?;
            if crc32c(&raw) != crc {
                return Err(format!("oid {oid}: data checksum mismatch in extent at {off}"));
            }
            if off + n * BS == buf.len() && raw[size - off..].iter().any(|&b| b != 0) {
                return Err(format!("oid {oid}: nonzero padding"));
            }
            buf[off..off + n * BS].copy_from_slice(&raw);
            blocks.extend(blk..blk + n as u64);
            end = off + n * BS;
        }
        if end != buf.len() {
            return Err(format!("oid {oid}: data covers {end} of {} bytes", buf.len()));
        }
        buf.truncate(size);
        Ok((buf, blocks))
    }

    fn lookup(&mut self, path: &str) -> R<(u64, Tables)> {
        let t = self.tables()?;
        let mut cur = ROOT;
        for comp in path.split('/').filter(|c| !c.is_empty()) {
            let hit = t.dirents.get(&cur).and_then(|v| v.iter().find(|d| d.name == comp.as_bytes()));
            match hit {
                Some(d) => cur = d.child,
                None => return Err(format!("{path}: not found")),
            }
        }
        Ok((cur, t))
    }
}

fn cmd_ls(fs: &mut Fs, path: &str) -> R<()> {
    let (oid, t) = fs.lookup(path)?;
    fn rec(t: &Tables, o: u64, prefix: &str) {
        let mut ents: Vec<&Dent> = t.dirents.get(&o).map(|v| v.iter().collect()).unwrap_or_default();
        ents.sort_by(|a, b| {
            (&a.name, a.child, a.kind, a.off, a.exact).cmp(&(&b.name, b.child, b.kind, b.off, b.exact))
        });
        for d in ents {
            let nm = format!("{prefix}/{}", String::from_utf8_lossy(&d.name));
            if d.kind == 2 {
                println!("     <DIR>  {nm}");
                rec(t, d.child, &nm);
            } else {
                match t.inodes.get(&d.child) {
                    Some(i) => println!("{:>10}  {nm}", i.size),
                    None => println!("{:>10}  {nm}", "?"),
                }
            }
        }
    }
    rec(&t, oid, path.trim_end_matches('/'));
    Ok(())
}

fn cmd_get(fs: &mut Fs, path: &str) -> R<Vec<u8>> {
    let (oid, t) = fs.lookup(path)?;
    let ino = t.inodes.get(&oid).ok_or("no inode")?;
    if ino.kind != 1 {
        return Err("not a file".into());
    }
    Ok(fs.content(oid, ino.size, &t.data)?.0)
}

#[derive(Default)]
struct Stats {
    nodes: u64,
    leaves: u64,
    items: u64,
    files: u64,
    dirs: u64,
    used: u64,
}

fn check_state(fs: &mut Fs, sb: &Sb) -> R<(Vec<String>, Stats)> {
    fs.sb = sb.clone();
    let mut errors: Vec<String> = Vec::new();
    let mut st = Stats::default();
    let mut owner: HashMap<u64, String> = HashMap::new();
    let mut visits: Vec<(u64, u8)> = Vec::new();
    let items = match fs.items(&mut |b, l| visits.push((b, l))) {
        Ok(i) => i,
        Err(e) => {
            st.nodes = visits.len() as u64;
            st.leaves = visits.iter().filter(|v| v.1 == 0).count() as u64;
            return Ok((vec![format!("tree: {e}")], st));
        }
    };
    let img_blocks_lo = 16 + 2 * sb.nb;
    let mut claim = |errors: &mut Vec<String>, blk: u64, what: String| {
        if blk < img_blocks_lo || blk >= sb.total {
            errors.push(format!("{what}: block {blk} outside the allocatable range"));
        } else if let Some(o) = owner.get(&blk) {
            errors.push(format!("block {blk} used by {o} and {what}"));
        }
        owner.insert(blk, what);
    };
    for &(blk, level) in &visits {
        st.nodes += 1;
        if level == 0 {
            st.leaves += 1;
        }
        claim(&mut errors, blk, format!("node@{blk}"));
    }
    st.items = items.len() as u64;
    let t = fs.tables()?;
    for (o, x, v) in &items {
        let ty = x >> 56;
        if !(INODE..=EXTENT).contains(&ty) {
            errors.push(format!("unknown item type {ty} at oid {o}"));
        }
        if *o >= sb.next_oid {
            errors.push(format!("oid {o} >= next_oid {}", sb.next_oid));
        }
        if ty == INODE && v.len() != 48 {
            errors.push(format!("oid {o}: inode length {}", v.len()));
        }
    }
    if t.inodes.get(&ROOT).is_none_or(|i| i.kind != 2) {
        errors.push("root directory inode missing".into());
    }
    let mut refs: HashMap<u64, Vec<u64>> = HashMap::new();
    for (d, ents) in &t.dirents {
        if t.inodes.get(d).is_none_or(|i| i.kind != 2) {
            errors.push(format!("dirents in non-directory {d}"));
        }
        for e in ents {
            let h = fnv(&e.name);
            if !e.exact || !(1..=255).contains(&e.name.len()) || !(h <= e.off && e.off < h + 8) {
                errors.push(format!("dir {d}: bad dirent {}", bytes_repr(&e.name)));
            }
            if std::str::from_utf8(&e.name).is_err() {
                errors.push(format!("dir {d}: name not UTF-8"));
            }
            if e.name.contains(&b'/') || e.name == b"." || e.name == b".." || e.name.iter().any(|&c| c < 32) {
                errors.push(format!("dir {d}: invalid name {}", bytes_repr(&e.name)));
            }
            let distinct: HashSet<&Vec<u8>> = ents.iter().map(|x| &x.name).collect();
            if distinct.len() != ents.len() {
                errors.push(format!("dir {d}: duplicate names"));
            }
            refs.entry(e.child).or_default().push(*d);
            match t.inodes.get(&e.child) {
                None => errors.push(format!("dir {d}: {} -> missing inode {}", bytes_repr(&e.name), e.child)),
                Some(i) => {
                    if i.kind != e.kind as u16 || i.parent != *d {
                        errors.push(format!("dir {d}: {} kind/parent mismatch", bytes_repr(&e.name)));
                    }
                }
            }
        }
    }
    for (o, ino) in &t.inodes {
        let nref = refs.get(o).map_or(0, |v| v.len());
        if *o != ROOT && nref != 1 {
            errors.push(format!("oid {o}: referenced by {nref} dirents"));
        }
        match ino.kind {
            1 => match fs.content(*o, ino.size, &t.data) {
                Ok((_, blocks)) => {
                    for b in blocks {
                        claim(&mut errors, b, format!("data of oid {o}"));
                    }
                }
                Err(e) => errors.push(e),
            },
            2 => {
                if t.data.contains_key(o) {
                    errors.push(format!("directory {o} has data"));
                }
            }
            k => errors.push(format!("oid {o}: unknown kind {k}")),
        }
    }
    for o in t.data.keys() {
        if !t.inodes.contains_key(o) {
            errors.push(format!("data items of missing inode {o}"));
        }
    }
    st.files = t.inodes.values().filter(|i| i.kind == 1).count() as u64;
    st.dirs = t.inodes.values().filter(|i| i.kind == 2).count() as u64;

    // Bitmap of this slot must equal the reachable set.
    let (nb, slot) = (sb.nb, sb.slot);
    let mut crcs = Vec::new();
    let mut used: BTreeSet<u64> = (0..16 + 2 * nb).collect();
    let mut bits = Vec::new();
    for i in 0..nb {
        let blk = if slot == 0 { sb.area.0 } else { sb.area.1 } + i;
        let raw = fs.img.read(blk, 1)?;
        if let Err(e) = verify(&raw, blk, T_BITMAP) {
            errors.push(format!("bitmap block {blk}: {e}"));
            return Ok((errors, st));
        }
        crcs.push(g32(&raw, 4));
        bits.extend_from_slice(&raw[32..]);
    }
    if crc32c(&crcs.iter().flat_map(|c| c.to_le_bytes()).collect::<Vec<u8>>()) != sb.summary {
        errors.push("bitmap summary checksum mismatch".into());
    }
    used.extend(owner.keys());
    let marked: BTreeSet<u64> =
        (0..bits.len() as u64 * 8).filter(|&i| bits[i as usize / 8] >> (i % 8) & 1 != 0).collect();
    if marked != used {
        let extra: Vec<u64> = marked.difference(&used).copied().collect();
        let missing: Vec<u64> = used.difference(&marked).copied().collect();
        errors.push(format!(
            "bitmap mismatch: leaked {}{} ({}), unmarked {} ({})",
            list_repr(&extra[..extra.len().min(8)]),
            if extra.len() > 8 { "..." } else { "" },
            extra.len(),
            list_repr(&missing[..missing.len().min(8)]),
            missing.len()
        ));
    }
    if marked.len() as u64 != sb.used {
        errors.push(format!("used count {} but {} bits set", sb.used, marked.len()));
    }
    st.used = marked.len() as u64;
    Ok((errors, st))
}

fn cmd_check(fs: &mut Fs) -> R<i32> {
    let mut worst = 0;
    for (idx, sb) in fs.sbs.clone().iter().enumerate() {
        let (errors, st) = check_state(fs, sb)?;
        let role = if idx == 0 { "active" } else { "older" };
        println!(
            "slot {} gen {} ({role}): height {}, {} nodes ({} leaves), {} items, {} files, {} dirs, {}/{} blocks used",
            sb.slot, sb.gen_, sb.height, st.nodes, st.leaves, st.items, st.files, st.dirs, st.used, sb.total
        );
        if !errors.is_empty() && idx > 0 && errors.iter().any(|e| e.contains("summary") || e.contains("bitmap block")) {
            println!("  older state superseded (its bitmap area was being rewritten): ignored");
            continue;
        }
        for e in errors.iter().take(30) {
            println!("  ERROR {e}");
        }
        if !errors.is_empty() {
            worst = 1;
        }
    }
    println!("DerpFS check: {}", if worst != 0 { "ERRORS" } else { "OK" });
    Ok(worst)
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
