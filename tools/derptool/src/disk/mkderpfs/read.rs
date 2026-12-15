//! reading: superblocks, the tree walk, the item tables, file contents, ls and get.

use super::*;

type Bound = Option<(u64, u64)>;

impl Fs {
    pub(super) fn new(mut img: Image) -> R<Fs> {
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
    pub(super) fn items(&mut self, visit: &mut dyn FnMut(u64, u8)) -> R<Vec<Item>> {
        let mut out = Vec::new();
        let (root, root_gen, height) = (self.sb.root, self.sb.root_gen, self.sb.height);
        self.walk(root, root_gen, (height - 1) as u8, None, None, 0, &mut out, visit)?;
        Ok(out)
    }

    pub(super) fn tables(&mut self) -> R<Tables> {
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

    pub(super) fn content(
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

    pub(super) fn lookup(&mut self, path: &str) -> R<(u64, Tables)> {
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

pub(super) fn cmd_ls(fs: &mut Fs, path: &str) -> R<()> {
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

pub(super) fn cmd_get(fs: &mut Fs, path: &str) -> R<Vec<u8>> {
    let (oid, t) = fs.lookup(path)?;
    let ino = t.inodes.get(&oid).ok_or("no inode")?;
    if ino.kind != 1 {
        return Err("not a file".into());
    }
    Ok(fs.content(oid, ino.size, &t.data)?.0)
}
