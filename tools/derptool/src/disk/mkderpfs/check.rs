//! check: verifies checksums and all invariants of both superblock states.

use super::*;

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

pub(super) fn cmd_check(fs: &mut Fs) -> R<i32> {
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
