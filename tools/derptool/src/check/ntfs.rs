//! NTFS structure checker (port of tools/ntfs_check.py).
//!
//!     derptool ntfs-check <image> <partition start sector> <folder> [expected-name ...] [file:name=size[:sha256] ...]
//!
//! Walks the $I30 index of a folder the way chkdsk does (see the Python original for the list of checks).
//! Exit code 0 only if everything holds. Every problem is reported as `NTFS CHECK FAILED: <message>`.

use super::sha256::{hex, sha256};
use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

pub type R<T> = Result<T, String>;

fn fail<T>(msg: String) -> R<T> {
    Err(msg)
}

fn get<'a>(b: &'a [u8], at: usize, len: usize) -> R<&'a [u8]> {
    match at.checked_add(len) {
        Some(end) if end <= b.len() => Ok(&b[at..end]),
        _ => fail(format!("structure runs out of its block at {at}+{len} of {}", b.len())),
    }
}
fn u16at(b: &[u8], at: usize) -> R<u16> {
    Ok(u16::from_le_bytes(get(b, at, 2)?.try_into().unwrap()))
}
fn u32at(b: &[u8], at: usize) -> R<u32> {
    Ok(u32::from_le_bytes(get(b, at, 4)?.try_into().unwrap()))
}
fn u64at(b: &[u8], at: usize) -> R<u64> {
    Ok(u64::from_le_bytes(get(b, at, 8)?.try_into().unwrap()))
}
fn utf16(b: &[u8]) -> String {
    let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&units)
}
/// Python's repr() of a string, so messages stay the same as the original's.
fn pyrepr(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::from(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(q);
    out
}
fn pybytes(b: &[u8]) -> String {
    let mut out = String::from("b'");
    for &c in b {
        match c {
            b'\'' => out.push_str("\\'"),
            b'\\' => out.push_str("\\\\"),
            0x20..=0x7e => out.push(c as char),
            _ => out.push_str(&format!("\\x{c:02x}")),
        }
    }
    out.push('\'');
    out
}
fn bit(bits: &[u8], i: u64) -> R<bool> {
    match bits.get((i / 8) as usize) {
        Some(b) => Ok(b >> (i % 8) & 1 != 0),
        None => fail(format!("bit {i} is outside its bitmap")),
    }
}

#[derive(Clone, Copy)]
pub struct Run {
    pub vcn: u64,
    pub count: u64,
    pub lcn: Option<u64>,
}

pub struct Attr {
    pub kind: u32,
    pub name: String,
    pub data: Vec<u8>,
}

pub struct Volume {
    f: File,
    file_len: u64,
    start: u64,
    pub cluster: u64,
    total: u64,
    record: u64,
    mft: Vec<Run>,
    upcase: Option<Vec<u16>>,
}

impl Volume {
    pub fn open(path: &str, start_sector: u64) -> R<Volume> {
        let f = File::open(path).map_err(|e| format!("{path}: {e}"))?;
        let file_len = f.metadata().map_err(|e| e.to_string())?.len();
        let mut v = Volume {
            f,
            file_len,
            start: start_sector * 512,
            cluster: 0,
            total: 0,
            record: 0,
            mft: vec![],
            upcase: None,
        };
        let boot = v.read(0, 512)?;
        let sector = u16at(&boot, 11)? as u64;
        v.cluster = sector * boot[13] as u64;
        if v.cluster == 0 {
            return fail("boot sector: cluster size 0".into());
        }
        v.total = u64at(&boot, 40)?.wrapping_mul(sector) / v.cluster;
        let mft_lcn = u64at(&boot, 48)?;
        let size = boot[64] as i8;
        v.record = if size > 0 { size as u64 * v.cluster } else { 1u64 << (-(size as i32)) as u32 };
        let first = v.read(mft_lcn.wrapping_mul(v.cluster), v.record)?;
        let rec = Volume::fix(&first, b"FILE")?;
        v.mft = match v.attr_runs(&rec, 0x80, "")? {
            Some(r) => r,
            None => return fail("$MFT has no data attribute".into()),
        };
        Ok(v)
    }

    fn read(&mut self, offset: u64, length: u64) -> R<Vec<u8>> {
        let at = self.start.wrapping_add(offset);
        if offset > u64::MAX / 2 || length > self.file_len || at.saturating_add(length) > self.file_len {
            return fail(format!("read beyond the image at {offset}"));
        }
        let mut buf = vec![0u8; length as usize];
        self.f.seek(SeekFrom::Start(at)).map_err(|e| e.to_string())?;
        self.f.read_exact(&mut buf).map_err(|_| format!("read beyond the image at {offset}"))?;
        Ok(buf)
    }

    /// Undoes the update sequence array.
    pub fn fix(block: &[u8], magic: &[u8; 4]) -> R<Vec<u8>> {
        let mut block = block.to_vec();
        if block.len() < 8 || block[..4] != magic[..] {
            return fail(format!("bad magic {} (expected {})", pybytes(&block[..block.len().min(4)]), pybytes(magic)));
        }
        let offset = u16at(&block, 4)? as usize;
        let count = u16at(&block, 6)? as usize;
        if count != block.len() / 512 + 1 {
            return fail(format!("update sequence count {count} for a {} byte block", block.len()));
        }
        let seq = get(&block, offset, 2)?.to_vec();
        for i in 1..count {
            let at = i * 512 - 2;
            if block[at..at + 2] != seq[..] {
                return fail(format!("update sequence mismatch in sector {i}"));
            }
            let src = get(&block, offset + 2 * i, 2)?.to_vec();
            block[at..at + 2].copy_from_slice(&src);
        }
        Ok(block)
    }

    /// The attributes of a record up to the first malformed one, plus the error that stopped the walk.
    fn attrs_partial(record: &[u8]) -> (Vec<Attr>, Option<String>) {
        let mut out = vec![];
        let mut walk = || -> R<()> {
            let mut at = u16at(record, 0x14)? as usize;
            let used = u32at(record, 0x18)? as usize;
            if used > record.len() || u32at(record, 0x1C)? as usize > record.len() {
                return fail("record sizes".into());
            }
            let mut last = 0u32;
            loop {
                let kind = u32at(record, at)?;
                if kind == 0xFFFF_FFFF {
                    break;
                }
                let length = u32at(record, at + 4)? as usize;
                if length < 0x18 || length % 8 != 0 || at + length > used {
                    return fail(format!("attribute length {length} at {at}"));
                }
                if kind < last {
                    return fail(format!("attributes not sorted by type (0x{kind:x} after 0x{last:x})"));
                }
                last = kind;
                let data = get(record, at, length)?;
                let nlen = data[9] as usize;
                let noff = u16at(data, 10)? as usize;
                let name = utf16(get(data, noff, 2 * nlen)?);
                out.push(Attr { kind, name, data: data.to_vec() });
                at += length;
            }
            if at + 8 != used {
                return fail(format!("record used size {used}, attributes end at {at}"));
            }
            Ok(())
        };
        let err = walk().err();
        (out, err)
    }

    pub fn attrs(&self, record: &[u8]) -> R<Vec<Attr>> {
        match Volume::attrs_partial(record) {
            (v, None) => Ok(v),
            (_, Some(e)) => Err(e),
        }
    }

    /// First attribute of kind and name; a malformed attribute list only matters if the search reaches it.
    fn find(&self, record: &[u8], kind: u32, name: &str) -> R<Option<Attr>> {
        let (v, err) = Volume::attrs_partial(record);
        if let Some(a) = v.into_iter().find(|a| a.kind == kind && a.name == name) {
            return Ok(Some(a));
        }
        match err {
            Some(e) => Err(e),
            None => Ok(None),
        }
    }

    pub fn decode_runs(&self, attr: &[u8]) -> R<Vec<Run>> {
        let mut at = u16at(attr, 0x20)? as usize;
        let (mut runs, mut vcn, mut lcn) = (vec![], 0i128, 0i128);
        loop {
            let head = *attr.get(at).ok_or("run list runs out of its attribute")?;
            if head == 0 {
                break;
            }
            let (ls, os) = ((head & 15) as usize, (head >> 4) as usize);
            if ls > 8 || os > 8 {
                return fail(format!("run list field sizes {ls} {os}"));
            }
            let mut count = 0u64;
            for (i, b) in get(attr, at + 1, ls)?.iter().enumerate() {
                count |= (*b as u64) << (8 * i);
            }
            let delta = if os > 0 {
                let bytes = get(attr, at + 1 + ls, os)?;
                let mut v = 0u64;
                for (i, b) in bytes.iter().enumerate() {
                    v |= (*b as u64) << (8 * i);
                }
                if bytes[os - 1] & 0x80 != 0 && os < 8 {
                    v |= u64::MAX << (8 * os);
                }
                Some(v as i64 as i128)
            } else {
                None
            };
            at += 1 + ls + os;
            if let Some(d) = delta {
                lcn += d;
                if lcn < 0 || lcn + count as i128 > self.total as i128 {
                    return fail(format!("run outside the volume: lcn {lcn} count {count}"));
                }
            }
            runs.push(Run { vcn: vcn as u64, count, lcn: delta.map(|_| lcn as u64) });
            vcn += count as i128;
        }
        let last = u64at(attr, 0x18)? as i128;
        if vcn != last + 1 {
            return fail(format!("runlist covers {vcn} clusters, last VCN says {}", last + 1));
        }
        Ok(runs)
    }

    fn attr_runs(&self, record: &[u8], kind: u32, name: &str) -> R<Option<Vec<Run>>> {
        match self.find(record, kind, name)? {
            Some(a) => Ok(Some(self.decode_runs(&a.data)?)),
            None => Ok(None),
        }
    }

    fn read_runs(&mut self, runs: &[Run], size: u64) -> R<Vec<u8>> {
        let mut out: Vec<u8> = vec![];
        for r in runs {
            if out.len() as u64 >= size {
                break;
            }
            let bytes = (r.count as u128 * self.cluster as u128).min((size - out.len() as u64) as u128) as u64;
            match r.lcn {
                Some(lcn) => {
                    let chunk = self.read(lcn.wrapping_mul(self.cluster), bytes)?;
                    out.extend_from_slice(&chunk);
                }
                None => out.resize(out.len() + bytes as usize, 0),
            }
        }
        Ok(out)
    }

    pub fn mft_record(&mut self, number: u64) -> R<Vec<u8>> {
        let want = number.saturating_add(1).saturating_mul(self.record);
        let mft = self.mft.clone();
        let data = self.read_runs(&mft, want)?;
        let from = (number.saturating_mul(self.record)).min(data.len() as u64) as usize;
        let rec = &data[from..];
        Volume::fix(&rec[..rec.len().min(self.record as usize)], b"FILE")
    }

    /// Value of the attribute (resident or not) and, for non-resident ones, the attribute header.
    pub fn attr_data(&mut self, record: &[u8], kind: u32, name: &str) -> R<(Option<Vec<u8>>, Option<Vec<u8>>)> {
        match self.find(record, kind, name)? {
            None => Ok((None, None)),
            Some(a) => {
                let a = a.data;
                if a[8] == 0 {
                    let off = u16at(&a, 0x14)? as usize;
                    let length = u32at(&a, 0x10)? as usize;
                    Ok((Some(get(&a, off, length)?.to_vec()), None))
                } else {
                    let size = u64at(&a, 0x30)?;
                    let runs = self.decode_runs(&a)?;
                    Ok((Some(self.read_runs(&runs, size)?), Some(a)))
                }
            }
        }
    }

    fn collate_key(&mut self, name: &[u8]) -> R<Vec<u16>> {
        if self.upcase.is_none() {
            let rec = self.mft_record(10)?;
            let data = self.attr_data(&rec, 0x80, "")?.0.ok_or("$UpCase has no data")?;
            self.upcase = Some(data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect());
        }
        let up = self.upcase.as_ref().unwrap();
        Ok(name
            .chunks_exact(2)
            .map(|c| {
                let u = u16::from_le_bytes([c[0], c[1]]);
                up.get(u as usize).copied().unwrap_or(u)
            })
            .collect())
    }
}

/// (name key bytes, file reference, child VCN, (allocated, real size) from the key)
type Entry = (Option<Vec<u8>>, u64, Option<u64>, Option<(u64, u64)>);

fn entries_of(node: &[u8], label: &str) -> R<(Vec<Entry>, u32)> {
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

fn check_file(vol: &mut Volume, names: &[Name], spec: &str) -> R<()> {
    let (name, rest) = spec.split_once('=').unwrap_or((spec, ""));
    let (size, digest) = rest.split_once(':').unwrap_or((rest, ""));
    let size: u64 = size.trim().parse().map_err(|_| format!("{name}: bad size {size:?}"))?;
    let entry = names.iter().find(|n| n.name == name).ok_or(format!("{name}: no entry"))?;
    let (entry_alloc, entry_size) = entry.sizes;
    if entry_size != size {
        return fail(format!("{name}: directory entry says size {entry_size}, expected {size}"));
    }
    let record = vol.mft_record(entry.record)?;
    let attrs: Vec<Attr> = vol.attrs(&record)?.into_iter().filter(|a| a.kind == 0x80 && a.name.is_empty()).collect();
    if attrs.len() != 1 {
        return fail(format!("{name}: {} unnamed $DATA attributes", attrs.len()));
    }
    let a = &attrs[0].data;
    let data;
    if a[8] == 0 {
        let value_len = u32at(a, 0x10)? as u64;
        if value_len != size || entry_alloc != 0 {
            return fail(format!("{name}: resident value of {value_len} bytes, entry allocated {entry_alloc}"));
        }
        data = vol.attr_data(&record, 0x80, "")?.0.unwrap_or_default();
    } else {
        let (alloc, dsize, init) = (u64at(a, 0x28)?, u64at(a, 0x30)?, u64at(a, 0x38)?);
        if dsize != size || init != size || alloc < size || alloc % vol.cluster != 0 || entry_alloc != alloc {
            return fail(format!(
                "{name}: alloc {alloc} size {dsize} init {init} (entry alloc {entry_alloc}), expected size {size}"
            ));
        }
        let runs = vol.decode_runs(a)?;
        let rec6 = vol.mft_record(6)?;
        let bits = vol.attr_data(&rec6, 0x80, "")?.0.ok_or("$Bitmap has no data")?;
        let (mut covered, mut used) = (0u64, HashSet::new());
        for r in &runs {
            if r.vcn != covered {
                return fail(format!("{name}: run list not contiguous"));
            }
            covered += r.count;
            let Some(lcn) = r.lcn else { continue };
            for c in lcn..lcn + r.count {
                if !used.insert(c) {
                    return fail(format!("{name}: cluster {c} used twice"));
                }
                if !bit(&bits, c)? {
                    return fail(format!("{name}: cluster {c} not marked in $Bitmap"));
                }
            }
        }
        if covered as u128 * vol.cluster as u128 != alloc as u128 {
            return fail(format!(
                "{name}: runs cover {} bytes, allocated {alloc}",
                covered as u128 * vol.cluster as u128
            ));
        }
        data = vol.read_runs(&runs, size)?;
    }
    if data.len() as u64 != size {
        return fail(format!("{name}: content has {} bytes, expected {size}", data.len()));
    }
    if !digest.is_empty() && hex(&sha256(&data)) != digest {
        return fail(format!("{name}: content differs"));
    }
    println!("NTFS FILE OK: {name}, {size} bytes");
    Ok(())
}

fn walk_to_folder(vol: &mut Volume, folder: &str) -> R<u64> {
    let mut number = 5u64;
    for part in folder.split('/').filter(|p| !p.is_empty()) {
        let record = vol.mft_record(number)?;
        let mut found = None;
        let root = vol.attr_data(&record, 0x90, "$I30")?.0.ok_or("not a directory")?;
        let data = vol.attr_data(&record, 0xA0, "$I30")?.0;
        let bs = u32at(&root, 8)? as usize;
        if bs == 0 {
            return fail("index block size 0".into());
        }
        let mut nodes = vec![get(&root, 16, root.len().saturating_sub(16))?.to_vec()];
        if let Some(data) = data {
            for off in (0..data.len()).step_by(bs) {
                let blk = &data[off..(off + bs).min(data.len())];
                if blk.starts_with(b"INDX") {
                    nodes.push(Volume::fix(blk, b"INDX")?[0x18..].to_vec());
                }
            }
        }
        for node in nodes {
            // like the original: a broken node is reported and skipped
            match entries_of(&node, "walk") {
                Err(e) => println!("NTFS CHECK FAILED: {e}"),
                Ok((entries, _)) => {
                    for (key, eref, _, _) in entries {
                        if let Some(k) = key {
                            if utf16(&k).to_lowercase() == part.to_lowercase() {
                                found = Some(eref & 0xFFFF_FFFF_FFFF);
                            }
                        }
                    }
                }
            }
        }
        number = found.ok_or(format!("folder {} not found", pyrepr(part)))?;
    }
    Ok(number)
}

pub fn run(args: &[String]) -> i32 {
    if args.len() < 3 {
        eprintln!(
            "usage: derptool ntfs-check <image> <partition start sector> <folder> [expected-name ...] [file:name=size[:sha256] ...]"
        );
        return 2;
    }
    let result = (|| -> R<()> {
        let start: u64 = args[1].parse().map_err(|_| format!("bad start sector {:?}", args[1]))?;
        let mut vol = Volume::open(&args[0], start)?;
        let number = walk_to_folder(&mut vol, &args[2])?;
        check_dir(&mut vol, number, &args[3..])?;
        Ok(())
    })();
    match result {
        Ok(()) => 0,
        Err(e) => {
            println!("NTFS CHECK FAILED: {e}");
            1
        }
    }
}
