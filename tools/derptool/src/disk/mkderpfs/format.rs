//! format: builds the tree of a new DerpFS volume bottom-up.

use super::*;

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

pub(super) fn fmt(img: &mut Image, label: &str, adds: &[String], set_type: bool) -> R<()> {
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
