//! The $I30 index of a folder: entries, the B+ tree walk and the checks on it.

use super::*;

/// (name key bytes, file reference, child VCN, (allocated, real size) from the key)
type Entry = (Option<Vec<u8>>, u64, Option<u64>, Option<(u64, u64)>);

pub(super) fn entries_of(node: &[u8], label: &str) -> R<(Vec<Entry>, u32)> {
    let first = u32at(node, 0)? as usize;
    let end = u32at(node, 4)? as usize;
    let alloc = u32at(node, 8)? as usize;
    let flags = u32at(node, 12)?;
    if first < 16 || first % 8 != 0 || end > node.len() || first > end || end > alloc {
        return fail(format!("{label}: node header first {first} end {end} allocated {alloc}"));
    }
    let (mut at, mut out) = (first, vec![]);
    loop {
        if at + 16 > end {
            return fail(format!("{label}: entry runs out of the node"));
        }
        let eref = u64at(node, at)?;
        let length = u16at(node, at + 8)? as usize;
        let key_len = u16at(node, at + 10)? as usize;
        let eflags = node[at + 12];
        if length < 16 || length % 8 != 0 || at + length > end {
            return fail(format!("{label}: entry length {length} at {at}"));
        }
        let mut child = None;
        if eflags & 1 != 0 {
            if length < 24 {
                return fail(format!("{label}: entry with a child pointer but length {length}"));
            }
            child = Some(u64at(node, at + length - 8)?);
        }
        if eflags & 2 != 0 {
            out.push((None, eref, child, None));
            at += length;
            break;
        }
        if key_len < 0x42 || 16 + key_len > length - if child.is_some() { 8 } else { 0 } {
            return fail(format!("{label}: key length {key_len} in an entry of {length}"));
        }
        let key = get(node, at + 16, key_len)?;
        let nlen = key[0x40] as usize;
        if 0x42 + 2 * nlen > key_len {
            return fail(format!("{label}: name does not fit its key"));
        }
        out.push((
            Some(key[0x42..0x42 + 2 * nlen].to_vec()),
            eref,
            child,
            Some((u64at(key, 0x28)?, u64at(key, 0x30)?)),
        ));
        at += length;
    }
    if at != end {
        return fail(format!("{label}: entries end at {at}, node says {end}"));
    }
    if (flags & 1 != 0) != out.iter().any(|e| e.2.is_some()) {
        return fail(format!("{label}: node flag {flags} does not match the child pointers"));
    }
    Ok((out, flags))
}

pub struct Name {
    pub name: String,
    pub record: u64,
    pub sizes: (u64, u64),
}

struct Walk<'a> {
    vol: &'a mut Volume,
    alloc_data: Vec<u8>,
    bitmap: Vec<u8>,
    block_size: usize,
    unit: u64,
    seen: HashSet<usize>,
    previous: Option<Vec<u16>>,
    deepest: u32,
    names: Vec<Name>,
}

impl Walk<'_> {
    fn visit(&mut self, entries: Vec<Entry>, label: &str, depth: u32) -> R<()> {
        if depth > 12 {
            return fail("tree too deep".into());
        }
        self.deepest = self.deepest.max(depth);
        for (key, eref, child, sizes) in entries {
            if let Some(c) = child {
                self.descend(c, depth + 1)?;
            }
            if let Some(key) = key {
                let k = self.vol.collate_key(&key)?;
                if let Some(p) = &self.previous {
                    if !(*p < k) {
                        return fail(format!("{label}: names out of order near {}", pyrepr(&utf16(&key))));
                    }
                }
                self.previous = Some(k);
                self.names.push(Name { name: utf16(&key), record: eref & 0xFFFF_FFFF_FFFF, sizes: sizes.unwrap() });
            }
        }
        Ok(())
    }

    fn descend(&mut self, vcn: u64, depth: u32) -> R<()> {
        let offset = (vcn as u128 * self.unit as u128) as u128;
        if offset % self.block_size as u128 != 0 || offset + self.block_size as u128 > self.alloc_data.len() as u128 {
            return fail(format!("child pointer {vcn} outside the index allocation"));
        }
        let offset = offset as usize;
        let block = offset / self.block_size;
        if !self.seen.insert(block) {
            return fail(format!("block {block} reachable twice"));
        }
        if !bit(&self.bitmap, block as u64)? {
            return fail(format!("block {block} is reachable but not marked in the bitmap"));
        }
        let data = Volume::fix(&self.alloc_data[offset..offset + self.block_size], b"INDX")?;
        let stored = u64at(&data, 0x10)?;
        if stored != vcn {
            return fail(format!("block {block} stores VCN {stored}, pointer says {vcn}"));
        }
        let (entries, _) = entries_of(&data[0x18..], &format!("block {block}"))?;
        self.visit(entries, &format!("block {block}"), depth)
    }
}

pub fn check_dir(vol: &mut Volume, number: u64, expected: &[String]) -> R<Vec<Name>> {
    let record = vol.mft_record(number)?;
    let root = vol.attr_data(&record, 0x90, "$I30")?.0.ok_or("not a directory")?;
    let block_size = u32at(&root, 8)? as usize;
    if block_size == 0 {
        return fail("index block size 0".into());
    }
    let unit = if block_size as u64 >= vol.cluster { vol.cluster } else { 512 };
    let (alloc_data, alloc_attr) = vol.attr_data(&record, 0xA0, "$I30")?;
    let bitmap = vol.attr_data(&record, 0xB0, "$I30")?.0;
    if let Some(attr) = &alloc_attr {
        let (a_alloc, a_size, a_init) = (u64at(attr, 0x28)?, u64at(attr, 0x30)?, u64at(attr, 0x38)?);
        if a_size != a_init || a_size % block_size as u64 != 0 || a_alloc < a_size || a_alloc % vol.cluster != 0 {
            return fail(format!("index allocation sizes {a_alloc} {a_size} {a_init}"));
        }
        // the clusters are marked as used in $Bitmap
        let rec6 = vol.mft_record(6)?;
        let bits = vol.attr_data(&rec6, 0x80, "")?.0.ok_or("$Bitmap has no data")?;
        for r in vol.decode_runs(attr)? {
            let lcn = r.lcn.ok_or("sparse index allocation")?;
            for c in lcn..lcn + r.count {
                if !bit(&bits, c)? {
                    return fail(format!("index cluster {c} is not marked in $Bitmap"));
                }
            }
        }
        if bitmap.is_none() {
            return fail("index allocation without a bitmap".into());
        }
    } else if bitmap.is_some() {
        return fail("bitmap without an index allocation".into());
    }
    let alloc_data = alloc_data.unwrap_or_default();
    let total_blocks = alloc_data.len() / block_size;
    let mut w = Walk {
        vol,
        alloc_data,
        bitmap: bitmap.unwrap_or_default(),
        block_size,
        unit,
        seen: HashSet::new(),
        previous: None,
        deepest: 0,
        names: vec![],
    };
    let (entries, rflags) = entries_of(get(&root, 16, root.len().saturating_sub(16))?, "root")?;
    if (rflags & 1 != 0) != (alloc_attr.is_some() && entries.iter().any(|e| e.2.is_some())) {
        return fail(format!("root large-index flag {rflags}"));
    }
    w.visit(entries, "root", 0)?;
    for block in 0..total_blocks {
        if bit(&w.bitmap, block as u64)? && !w.seen.contains(&block) {
            return fail(format!("block {block} is marked in the bitmap but not reachable"));
        }
    }
    let Walk { vol, seen, deepest, names, .. } = w;
    // every entry refers to a record that is in use and has the same name
    for n in &names {
        let rec = vol.mft_record(n.record)?;
        if u16at(&rec, 0x16)? & 1 == 0 {
            return fail(format!("{}: record {} not in use", n.name, n.record));
        }
        let mut ok = false;
        for a in vol.attrs(&rec)? {
            if a.kind == 0x30 && a.data[8] == 0 {
                if let Some(&nlen) = a.data.get(0x18 + 0x40) {
                    if let Some(raw) = a.data.get(0x18 + 0x42..0x18 + 0x42 + 2 * nlen as usize) {
                        ok |= utf16(raw) == n.name;
                    }
                }
            }
        }
        if !ok {
            return fail(format!("{}: record {} has no $FILE_NAME with this name", n.name, n.record));
        }
    }
    for want in expected {
        if !want.starts_with("file:") && !names.iter().any(|n| &n.name == want) {
            return fail(format!("missing entry {}", pyrepr(want)));
        }
    }
    for want in expected {
        if let Some(spec) = want.strip_prefix("file:") {
            check_file(vol, &names, spec)?;
        }
    }
    println!(
        "NTFS CHECK OK: {} entries, {} blocks in use of {}, {} levels of blocks",
        names.len(),
        seen.len(),
        total_blocks,
        deepest
    );
    Ok(names)
}
