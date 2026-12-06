//! NTFS. Writing is limited to replacing the content of an existing file. A file
//! that grows gets free clusters from $Bitmap; clusters are never freed. A size
//! change updates the file's MFT record and its directory index entries. Layouts follow the Linux-NTFS project documentation: boot
//! sector, MFT records with update sequence fixups, attributes and runlists,
//! $ATTRIBUTE_LIST and $I30 B+tree indexes. Every on-disk value is untrusted;
//! slicing goes through `get`, so damage yields an error instead of a panic.

use crate::block::Result;
use crate::fs::{DirEntry, FileSystem, Kind};
use crate::part::Volume;
use crate::println;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

const REC_BITMAP: u64 = 6;
const AT_STANDARD_INFO: u32 = 0x10;
const AT_FILE_NAME: u32 = 0x30;
const AT_BITMAP: u32 = 0xB0;
const AT_ATTRIBUTE_LIST: u32 = 0x20;
const AT_VOLUME_INFO: u32 = 0x70;
const AT_DATA: u32 = 0x80;
const AT_INDEX_ROOT: u32 = 0x90;
const AT_INDEX_ALLOC: u32 = 0xA0;
const AT_REPARSE: u32 = 0xC0;

const REC_IN_USE: u64 = 1;
const REC_IS_DIR: u64 = 2;
const COMPRESSED_OR_ENCRYPTED: u16 = 0x40FF;
const SPARSE_FLAG: u16 = 0x8000;

const REC_ROOT: u64 = 5;
const REF_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;
const SPARSE: u64 = u64::MAX;
const MAX_RUNS: usize = 1 << 20;
const MAX_FILE: u64 = 32 * 1024 * 1024;
const MAX_ATTR_LIST: u64 = 4 << 20;
const MAX_DEPTH: u32 = 16;

const DAMAGED: &str = "damaged NTFS structure";
const COMPRESSED: &str = "compressed/encrypted NTFS files are not supported";

fn get(b: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    at.checked_add(len).and_then(|end| b.get(at..end)).ok_or(DAMAGED)
}

/// Little-endian value of `len` <= 8 bytes.
fn le(b: &[u8], at: usize, len: usize) -> Result<u64> {
    Ok(get(b, at, len)?.iter().rev().fold(0, |v, &x| v << 8 | x as u64))
}

fn utf16_is(units: &[u8], name: &str) -> bool {
    units.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).eq(name.encode_utf16())
}

#[derive(Clone, Copy)]
struct Run {
    vcn: u64,
    len: u64,
    lcn: u64,
}

/// One attribute with all its pieces merged.
#[derive(Default)]
struct Attr {
    resident: bool,
    value: Vec<u8>,
    runs: Vec<Run>,
    size: u64,
    init: u64,
    end_vcn: u64,
    flags: u16,
    compression_unit: u64,
}

/// The attribute starting at `at`, validated, or None at the end.
fn attr_at(record: &[u8], at: usize) -> Option<&[u8]> {
    let used = (le(record, 0x18, 4).ok()? as usize).min(record.len());
    let len = le(record, at + 4, 4).ok()? as usize;
    if le(record, at, 4).ok()? == 0xFFFF_FFFF || len < 0x18 || len % 8 != 0 || at + len > used {
        return None;
    }
    let a = &record[at..at + len];
    if a[8] != 0 && len < 0x40 {
        return None;
    }
    Some(a)
}

fn attr_name(a: &[u8]) -> Result<&[u8]> {
    get(a, le(a, 0x0A, 2)? as usize, a[9] as usize * 2)
}

fn find_in_record<'a>(record: &'a [u8], kind: u32, name: &str, id: Option<u64>) -> Option<&'a [u8]> {
    let mut at = le(record, 0x14, 2).ok()? as usize;
    while let Some(a) = attr_at(record, at) {
        if le(a, 0, 4) == Ok(kind as u64) && attr_name(a).is_ok_and(|n| utf16_is(n, name))
            && id.is_none_or(|id| le(a, 0x0E, 2) == Ok(id))
        {
            return Some(a);
        }
        at += a.len();
    }
    None
}

/// Checks the magic and applies the update sequence array (512-byte stride).
fn fixup(b: &mut [u8], magic: &[u8; 4]) -> Result<()> {
    let (offset, count) = (le(b, 4, 2)? as usize, le(b, 6, 2)? as usize);
    if &b[..4] != magic || count != b.len() / 512 + 1 || offset % 2 != 0 || offset < 8 || offset + 2 * count > 510 {
        return Err(DAMAGED);
    }
    let sequence = [b[offset], b[offset + 1]];
    for i in 1..count {
        let at = i * 512 - 2;
        if b[at..at + 2] != sequence {
            return Err(DAMAGED); // torn write
        }
        b.copy_within(offset + 2 * i..offset + 2 * i + 2, at);
    }
    Ok(())
}

struct Ntfs {
    writable: bool,
    volume: Volume,
    bytes: u64,
    clusters: u64,
    sector_bytes: usize,
    cluster: u64,
    record_size: usize,
    mft: Vec<Run>,
    mft_records: u64,
}

impl Ntfs {
    fn read_bytes(&self, mut offset: u64, mut out: &mut [u8]) -> Result<()> {
        if offset > self.bytes || out.len() as u64 > self.bytes - offset {
            return Err(DAMAGED);
        }
        while !out.is_empty() {
            let (lba, within) = (offset / 512, (offset % 512) as usize);
            let n = if within != 0 || out.len() < 512 {
                let n = (512 - within).min(out.len());
                let mut sector = [0u8; 512];
                self.volume.read(lba, &mut sector)?;
                out[..n].copy_from_slice(&sector[within..within + n]);
                n
            } else {
                let n = (out.len() / 512 * 512).min(128 * 1024);
                self.volume.read(lba, &mut out[..n])?;
                n
            };
            out = &mut out[n..];
            offset += n as u64;
        }
        Ok(())
    }

    /// Reads a run-mapped stream. Holes read as zeros.
    fn read_runs(&self, runs: &[Run], mut offset: u64, mut out: &mut [u8]) -> Result<()> {
        let mut i = 0;
        while !out.is_empty() {
            let vcn = offset / self.cluster;
            while i < runs.len() && runs[i].vcn + runs[i].len <= vcn {
                i += 1;
            }
            let run = *runs.get(i).filter(|r| r.vcn <= vcn).ok_or(DAMAGED)?;
            let within = offset - run.vcn * self.cluster;
            let n = (run.len * self.cluster - within).min(out.len() as u64) as usize;
            let (head, tail) = out.split_at_mut(n);
            if run.lcn == SPARSE {
                head.fill(0);
            } else {
                self.read_bytes(run.lcn * self.cluster + within, head)?;
            }
            out = tail;
            offset += n as u64;
        }
        Ok(())
    }

    /// Writes into the clusters of a stream, from a sector aligned `offset`;
    /// nothing is allocated.
    fn write_runs(&self, runs: &[Run], offset: u64, data: &[u8]) -> Result<()> {
        if offset % 512 != 0 {
            return Err(DAMAGED);
        }
        // find every target before the first byte is written
        let mut pieces = Vec::new(); // (lba, sectors)
        let (mut position, mut left) = (offset, (data.len() as u64).div_ceil(512) * 512);
        for run in runs {
            let (start, end) = (run.vcn * self.cluster, (run.vcn + run.len) * self.cluster);
            if left == 0 || position >= end {
                continue;
            }
            if position < start || run.lcn == SPARSE || run.lcn == 0 || run.lcn + run.len > self.clusters {
                return Err(DAMAGED);
            }
            let n = left.min(end - position);
            pieces.push(((run.lcn * self.cluster + position - start) / 512, n / 512));
            (position, left) = (position + n, left - n);
        }
        if left != 0 {
            return Err(DAMAGED);
        }
        let (mut at, mut sector) = (0, [0u8; 512]);
        for (mut lba, mut sectors) in pieces {
            while sectors > 0 {
                let left = data.len() - at;
                let n = if left >= 512 {
                    let n = (left / 512).min(256).min(sectors as usize);
                    self.volume.write(lba, &data[at..at + n * 512])?;
                    at += n * 512;
                    n as u64
                } else {
                    // the rest of the last sector stays as it is
                    self.volume.read(lba, &mut sector)?;
                    sector[..left].copy_from_slice(&data[at..]);
                    self.volume.write(lba, &sector)?;
                    at = data.len();
                    1
                };
                (lba, sectors) = (lba + n, sectors - n);
            }
        }
        Ok(())
    }

    /// The offsets of the index entries for file `number` within an index node.
    fn matches(node: &[u8], base: usize, number: u64, out: &mut Vec<usize>) -> Result<()> {
        let (mut at, total) = (le(node, 0, 4)? as usize, le(node, 4, 4)? as usize);
        if at < 16 || total > node.len() {
            return Err(DAMAGED);
        }
        loop {
            let header = get(&node[..total], at, 16)?;
            let (len, key_len, flags) = (le(header, 8, 2)? as usize, le(header, 10, 2)? as usize, header[12]);
            if flags & 2 != 0 {
                return Ok(());
            }
            if len < 16 || len % 8 != 0 {
                return Err(DAMAGED);
            }
            get(&node[..total], at, len)?;
            if le(header, 0, 8)? & REF_MASK == number {
                if key_len < 0x42 || key_len > len - 16 {
                    return Err(DAMAGED);
                }
                out.push(base + at);
            }
            at += len;
        }
    }

    /// Prepares the metadata writes for a new size of file `number`: its record
    /// and the copies of the size in the directory index. Nothing is written.
    fn resize(&self, number: u64, record: &[u8], size: u64, plan: &mut Plan) -> Result<Vec<Update>> {
        const HARD: &str = "NTFS: this file's size cannot be changed yet";
        // records the mirror of the MFT covers would need a second write
        let mirrored = (self.cluster / self.record_size as u64).max(4);
        if find_in_record(record, AT_ATTRIBUTE_LIST, "", None).is_some() {
            return Err(HARD);
        }
        let (mut at, mut parent, mut names) = (le(record, 0x14, 2)? as usize, None, 0);
        while let Some(a) = attr_at(record, at) {
            if le(a, 0, 4)? == AT_FILE_NAME as u64 {
                let directory = le(a, le(a, 0x14, 2)? as usize, 8)?;
                if a[8] != 0 || parent.is_some_and(|p| p != directory) {
                    return Err(HARD); // hard links in several directories
                }
                (parent, names) = (Some(directory), names + 1);
            }
            at += a.len();
        }
        let parent = parent.ok_or(DAMAGED)?;
        let directory = parent & REF_MASK;
        let mut directory_record = self.entry_record(parent)?;
        if directory < mirrored && directory != REC_ROOT
            || find_in_record(&directory_record, AT_ATTRIBUTE_LIST, "", None).is_some()
        {
            return Err(HARD);
        }

        let mut updates = Vec::new();
        let mut found = 0;
        // entries in the directory's own record
        let root = find_in_record(&directory_record, AT_INDEX_ROOT, "$I30", None).filter(|a| a[8] == 0).ok_or(DAMAGED)?;
        let node_at = root.as_ptr() as usize - directory_record.as_ptr() as usize + le(root, 0x14, 2)? as usize + 16;
        let mut at = Vec::new();
        Self::matches(directory_record.get(node_at..).ok_or(DAMAGED)?, node_at, number, &mut at)?;
        if !at.is_empty() {
            if directory < mirrored {
                return Err(HARD);
            }
            found += at.len();
            for entry in at {
                put(&mut directory_record, entry + 16 + 0x28, plan.alloc)?;
                put(&mut directory_record, entry + 16 + 0x30, size)?;
            }
            let offset = directory * self.record_size as u64;
            updates.push(Update { runs: self.mft.clone(), offset, data: directory_record, protect: true });
        }
        // entries in index blocks that are in use
        if let Some(alloc) = self.attr(directory, AT_INDEX_ALLOC, "$I30")? {
            let root = self.attr(directory, AT_INDEX_ROOT, "$I30")?.ok_or(DAMAGED)?;
            let block_size = le(&root.value, 8, 4)?;
            let bitmap = self.attr(directory, AT_BITMAP, "$I30")?.ok_or(DAMAGED)?;
            if !(512..=65536).contains(&block_size) || !block_size.is_power_of_two() || alloc.resident
                || alloc.size > 64 << 20 || bitmap.size > 1 << 16
            {
                return Err(DAMAGED);
            }
            let mut used = alloc::vec![0; bitmap.size as usize];
            self.read_attr(&bitmap, 0, &mut used)?;
            for i in 0..alloc.size / block_size {
                if used.get(i as usize / 8).is_none_or(|b| b >> (i % 8) & 1 == 0) {
                    continue;
                }
                let mut block = alloc::vec![0; block_size as usize];
                self.read_attr(&alloc, i * block_size, &mut block)?;
                fixup(&mut block, b"INDX")?;
                let mut at = Vec::new();
                Self::matches(&block[0x18..], 0x18, number, &mut at)?;
                if at.is_empty() {
                    continue;
                }
                found += at.len();
                for entry in at {
                    put(&mut block, entry + 16 + 0x28, plan.alloc)?;
                    put(&mut block, entry + 16 + 0x30, size)?;
                }
                updates.push(Update { runs: alloc.runs.clone(), offset: i * block_size, data: block, protect: true });
            }
        }
        if found != names {
            return Err("damaged NTFS directory index");
        }

        let mut record = record.to_vec();
        let a = find_in_record(&record, AT_DATA, "", None).filter(|a| a[8] != 0).ok_or(HARD)?;
        let data_at = a.as_ptr() as usize - record.as_ptr() as usize;
        if let Some(mapping) = plan.mapping.take() {
            // a new attribute with the longer runlist replaces the old one
            if le(a, 0x20, 2)? != 0x40 || a[9] != 0 {
                return Err(HARD);
            }
            let (old_len, used) = (le(a, 4, 4)? as usize, le(&record, 0x18, 4)? as usize);
            let mut new = a[..0x40].to_vec();
            new.extend_from_slice(&mapping);
            new.resize(new.len().next_multiple_of(8), 0);
            let new_used = used - old_len + new.len();
            if new_used > le(&record, 0x1C, 4)? as usize || data_at + old_len > used {
                return Err("NTFS: no room in the file record for more fragments");
            }
            put(&mut new, 0x18, plan.alloc / self.cluster - 1)?;
            let length = new.len() as u32;
            new[4..8].copy_from_slice(&length.to_le_bytes());
            let tail = record[data_at + old_len..used].to_vec();
            record.truncate(data_at);
            record.extend_from_slice(&new);
            record.extend_from_slice(&tail);
            record.resize(self.record_size, 0);
            record[0x18..0x1C].copy_from_slice(&(new_used as u32).to_le_bytes());
            put(&mut record, data_at + 0x28, plan.alloc)?;
        }
        put(&mut record, data_at + 0x30, size)?;
        put(&mut record, data_at + 0x38, size)?;
        updates.push(Update { runs: self.mft.clone(), offset: number * self.record_size as u64, data: record, protect: true });
        for update in updates.iter_mut().filter(|u| u.protect) {
            protect(&mut update.data)?;
        }
        updates.extend(plan.bitmap.take());
        Ok(updates)
    }

    /// Gets free clusters for a file that grows to `size`. Nothing is written.
    fn grow(&self, a: &Attr, size: u64) -> Result<Plan> {
        const ROOM: &str = "NTFS: not enough free space, or too fragmented";
        let last = *a.runs.last().ok_or(DAMAGED)?;
        let total = size.div_ceil(self.cluster);
        let mut need = total.checked_sub(a.end_vcn).ok_or(DAMAGED)?;
        let bitmap = self.attr(REC_BITMAP, AT_DATA, "")?.ok_or(DAMAGED)?;
        if bitmap.resident || bitmap.size > 16 << 20 || bitmap.size * 8 < self.clusters
            || bitmap.flags & (COMPRESSED_OR_ENCRYPTED | SPARSE_FLAG) != 0
        {
            return Err("NTFS: cannot use this volume's cluster bitmap");
        }
        let mut bits = alloc::vec![0; bitmap.size as usize];
        self.read_attr(&bitmap, 0, &mut bits)?;
        // free clusters, starting behind the file, in at most four pieces
        let near = (last.lcn + last.len).min(self.clusters);
        let mut pieces: Vec<(u64, u64)> = Vec::new();
        let (mut low, mut high) = (usize::MAX, 0);
        for cluster in (near..self.clusters).chain(0..near) {
            if need == 0 {
                break;
            }
            let (byte, bit) = (cluster as usize / 8, cluster % 8);
            if bits[byte] >> bit & 1 != 0 {
                continue;
            }
            bits[byte] |= 1 << bit;
            (low, high) = (low.min(byte), high.max(byte));
            need -= 1;
            let pieces_now = pieces.len();
            match pieces.last_mut() {
                Some(p) if p.0 + p.1 == cluster => p.1 += 1,
                _ if pieces_now == 4 => return Err(ROOM),
                _ => pieces.push((cluster, 1)),
            }
        }
        if need != 0 {
            return Err(ROOM);
        }
        let mut runs = a.runs.clone();
        let mut vcn = a.end_vcn;
        for (lcn, len) in pieces {
            match runs.last_mut() {
                Some(r) if r.lcn != SPARSE && r.lcn + r.len == lcn => r.len += len,
                _ => runs.push(Run { vcn, len, lcn }),
            }
            vcn += len;
        }
        let first = low & !511;
        let end = (high + 1).min(bits.len());
        let update = Update { runs: bitmap.runs, offset: first as u64, data: bits[first..end].to_vec(), protect: false };
        let mapping = encode_runs(&runs);
        Ok(Plan { runs, alloc: total * self.cluster, mapping: Some(mapping), bitmap: Some(update) })
    }

    /// Decodes a mapping pairs array starting at `vcn`; returns the next VCN.
    fn decode_runs(&self, p: &[u8], mut vcn: u64, runs: &mut Vec<Run>) -> Result<u64> {
        let max_vcn = (1u64 << 62) / self.cluster;
        let (mut lcn, mut at) = (0u64, 0);
        if vcn > max_vcn {
            return Err(DAMAGED);
        }
        while at < p.len() && p[at] != 0 {
            let (length_size, offset_size) = ((p[at] & 15) as usize, (p[at] >> 4) as usize);
            if length_size == 0 || length_size > 8 || offset_size > 8 {
                return Err(DAMAGED);
            }
            let count = le(p, at + 1, length_size)?;
            let mut delta = le(p, at + 1 + length_size, offset_size)?;
            if offset_size > 0 && offset_size < 8 && delta >> (8 * offset_size - 1) & 1 != 0 {
                delta |= u64::MAX << (8 * offset_size); // sign extend
            }
            at += 1 + length_size + offset_size;
            if count == 0 || count > max_vcn - vcn || runs.len() >= MAX_RUNS {
                return Err(DAMAGED);
            }
            let mut start = SPARSE; // no offset: a hole, the previous LCN stays
            if offset_size > 0 {
                lcn = lcn.wrapping_add(delta);
                if lcn >= self.clusters || count > self.clusters - lcn {
                    return Err(DAMAGED);
                }
                start = lcn;
            }
            runs.push(Run { vcn, len: count, lcn: start });
            vcn += count;
        }
        Ok(vcn)
    }

    /// Adds one piece of an attribute. Sizes and flags come from the first.
    fn add_piece(&self, a: &[u8], out: &mut Attr, first: bool) -> Result<()> {
        if a[8] == 0 {
            if !first {
                return Err(DAMAGED);
            }
            out.value = get(a, le(a, 0x14, 2)? as usize, le(a, 0x10, 4)? as usize)?.to_vec();
            out.resident = true;
            out.size = out.value.len() as u64;
            out.init = out.size;
            out.flags = le(a, 0x0C, 2)? as u16;
            return Ok(());
        }
        let (low, high) = (le(a, 0x10, 8)?, le(a, 0x18, 8)?);
        if out.resident {
            return Err(DAMAGED);
        }
        if first {
            if low != 0 {
                return Err(DAMAGED);
            }
            out.flags = le(a, 0x0C, 2)? as u16;
            out.compression_unit = le(a, 0x22, 2)?;
            out.size = le(a, 0x30, 8)?;
            out.init = le(a, 0x38, 8)?.min(out.size);
        } else if low != out.end_vcn {
            return Err(DAMAGED); // pieces must be contiguous
        }
        let runs_at = le(a, 0x20, 2)? as usize;
        let p = a.get(runs_at..).filter(|_| runs_at >= 0x40).ok_or(DAMAGED)?;
        let end = self.decode_runs(p, low, &mut out.runs)?;
        if end != high.wrapping_add(1) && !(end == low && high <= low) {
            return Err("damaged NTFS runlist");
        }
        out.end_vcn = end;
        Ok(())
    }

    fn record(&self, number: u64) -> Result<Vec<u8>> {
        if number >= self.mft_records {
            return Err("bad MFT record number");
        }
        let mut b = alloc::vec![0; self.record_size];
        self.read_runs(&self.mft, number * self.record_size as u64, &mut b)?;
        fixup(&mut b, b"FILE").map_err(|_| "damaged MFT record")?;
        let (first, used) = (le(&b, 0x14, 2)? as usize, le(&b, 0x18, 4)? as usize);
        if le(&b, 0x16, 2)? & REC_IN_USE == 0 {
            return Err("deleted MFT record");
        }
        if first < 0x18 || first % 8 != 0 || used > self.record_size || first + 8 > used
            || (le(&b, 4, 2)? >= 0x30 && le(&b, 0x2C, 4)? != number & 0xFFFF_FFFF)
        {
            return Err("damaged MFT record");
        }
        Ok(b)
    }

    fn read_attr(&self, a: &Attr, offset: u64, out: &mut [u8]) -> Result<()> {
        let mut len = out.len() as u64;
        if offset > a.size || len > a.size - offset {
            return Err(DAMAGED);
        }
        if a.resident {
            out.copy_from_slice(get(&a.value, offset as usize, out.len())?);
            return Ok(());
        }
        if offset + len > a.init {
            len = a.init.saturating_sub(offset);
            out[len as usize..].fill(0);
        }
        self.read_runs(&a.runs, offset, &mut out[..len as usize])
    }

    /// Attribute (kind, name) of base record `number`, following $ATTRIBUTE_LIST.
    fn attr(&self, number: u64, kind: u32, name: &str) -> Result<Option<Attr>> {
        let record = self.record(number)?;
        let list = find_in_record(&record, AT_ATTRIBUTE_LIST, "", None);
        let mut out = Attr::default();
        let Some(list) = list.filter(|_| kind != AT_ATTRIBUTE_LIST) else {
            return match find_in_record(&record, kind, name, None) {
                Some(a) => {
                    self.add_piece(a, &mut out, true)?;
                    Ok(Some(out))
                }
                None => Ok(None),
            };
        };
        let mut info = Attr::default();
        self.add_piece(list, &mut info, true)?;
        if info.size > MAX_ATTR_LIST || (!info.resident && info.flags & COMPRESSED_OR_ENCRYPTED != 0) {
            return Err(DAMAGED);
        }
        let mut entries = alloc::vec![0; info.size as usize];
        self.read_attr(&info, 0, &mut entries)?;
        let (mut at, mut found) = (0, false);
        while at + 0x1A <= entries.len() {
            let len = le(&entries, at + 4, 2)? as usize;
            if len < 0x1A {
                return Err(DAMAGED);
            }
            let e = get(&entries, at, len)?;
            at += len;
            if le(e, 0, 4)? != kind as u64 || !utf16_is(get(e, e[7] as usize, e[6] as usize * 2)?, name) {
                continue;
            }
            let piece = le(e, 0x10, 8)? & REF_MASK;
            let extension;
            let source = if piece == number {
                &record
            } else {
                extension = self.record(piece)?;
                if le(&extension, 0x20, 8)? & REF_MASK != number {
                    return Err(DAMAGED); // extension record of another file
                }
                &extension
            };
            let a = find_in_record(source, kind, name, Some(le(e, 0x18, 2)?)).ok_or(DAMAGED)?;
            self.add_piece(a, &mut out, !found)?;
            found = true;
            if out.resident {
                break;
            }
        }
        Ok(found.then_some(out))
    }

    /// The record a directory entry points to, checked to still be that file.
    fn entry_record(&self, reference: u64) -> Result<Vec<u8>> {
        let record = self.record(reference & REF_MASK)?;
        if reference >> 48 != 0 && le(&record, 0x10, 2)? != reference >> 48 {
            return Err("stale directory entry");
        }
        if le(&record, 0x20, 8)? & REF_MASK != 0 {
            return Err("damaged MFT record");
        }
        Ok(record)
    }

    /// Walks one index node in order: subnode first, then the entry.
    fn walk(&self, ix: &mut Index, node: &[u8], depth: u32) -> Result<()> {
        let (mut at, total) = (le(node, 0, 4)? as usize, le(node, 4, 4)? as usize);
        if at < 16 || total > node.len() || at > total {
            return Err(DAMAGED);
        }
        loop {
            let header = get(&node[..total], at, 16)?;
            let (len, key_len, flags) = (le(header, 8, 2)? as usize, le(header, 10, 2)? as usize, header[12]);
            let room = if flags & 1 != 0 { 24 } else { 16 };
            if len < room || len % 8 != 0 {
                return Err(DAMAGED);
            }
            let e = get(&node[..total], at, len)?;
            if flags & 1 != 0 {
                self.walk_child(ix, le(e, len - 8, 8)?, depth + 1)?;
            }
            if flags & 2 != 0 {
                return Ok(()); // end entry: no key
            }
            if key_len > len - room {
                return Err(DAMAGED);
            }
            let key = get(e, 16, key_len)?;
            // $FILE_NAME key; namespace 2 is the DOS 8.3 alias
            let name_len = le(key, 0x40, 1)? as usize;
            if le(key, 0x41, 1)? != 2 {
                let units = get(key, 0x42, name_len * 2)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
                let name = char::decode_utf16(units).map(|c| c.unwrap_or('?')).collect();
                ix.entries.push((name, le(e, 0, 8)?, le(key, 0x30, 8)?));
            }
            at += len;
        }
    }

    fn walk_child(&self, ix: &mut Index, vcn: u64, depth: u32) -> Result<()> {
        ix.visits = ix.visits.checked_sub(1).ok_or(DAMAGED)?;
        let alloc = ix.alloc.as_ref().ok_or(DAMAGED)?;
        if depth > MAX_DEPTH {
            return Err(DAMAGED);
        }
        let size = ix.block_size;
        // Subnode VCNs count clusters, or smaller units if a block is smaller
        // than a cluster: 512 bytes (ntfs-3g) or one sector (Linux).
        let units = if size >= self.cluster { [self.cluster, self.cluster] } else { [512, self.sector_bytes as u64] };
        let mut block = alloc::vec![0; size as usize];
        for unit in units {
            let Some(offset) = vcn.checked_mul(unit).filter(|o| o.checked_add(size).is_some_and(|end| end <= alloc.size)) else {
                continue;
            };
            self.read_attr(alloc, offset, &mut block)?;
            if le(&block, 0x10, 8)? == vcn && fixup(&mut block, b"INDX").is_ok() {
                return self.walk(ix, &block[0x18..], depth);
            }
        }
        Err(DAMAGED)
    }

    /// (name, file reference, cached size) of every entry of a directory.
    fn entries(&self, directory: u64) -> Result<Vec<(String, u64, u64)>> {
        const BAD: &str = "damaged NTFS directory index";
        let root = self.attr(directory, AT_INDEX_ROOT, "$I30")?.ok_or("not a directory")?;
        if !root.resident || root.value.len() < 0x20 || le(&root.value, 0, 4)? != 0x30 {
            return Err(BAD);
        }
        let alloc = self.attr(directory, AT_INDEX_ALLOC, "$I30")?;
        let block_size = le(&root.value, 8, 4)?;
        if !(512..=65536).contains(&block_size) || !block_size.is_power_of_two()
            || alloc.as_ref().is_some_and(|a| a.resident || a.flags & COMPRESSED_OR_ENCRYPTED != 0 || a.size > 64 << 20)
        {
            return Err(BAD);
        }
        let visits = alloc.as_ref().map_or(0, |a| a.size / block_size + 1);
        let mut ix = Index { alloc, block_size, visits, entries: Vec::new() };
        self.walk(&mut ix, &root.value[16..], 0).map_err(|_| BAD)?;
        Ok(ix.entries)
    }

    /// Resolves an absolute path to (record number, record).
    fn lookup(&self, path: &str) -> Result<(u64, Vec<u8>)> {
        let mut reference = REC_ROOT;
        let mut record = self.entry_record(reference)?;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            if le(&record, 0x16, 2)? & REC_IS_DIR == 0 {
                return Err("not a directory");
            }
            let folded = |s: &str| s.chars().flat_map(char::to_uppercase).collect::<String>();
            let wanted = folded(part);
            reference = self.entries(reference & REF_MASK)?.into_iter()
                .find(|e| folded(&e.0) == wanted).ok_or("not found")?.1;
            record = self.entry_record(reference)?;
        }
        Ok((reference & REF_MASK, record))
    }

    /// Refuses files whose unnamed $DATA is not their real content.
    fn check_special(&self, number: u64, record: &[u8]) -> Result<()> {
        if let Some(si) = find_in_record(record, AT_STANDARD_INFO, "", None).filter(|a| a[8] == 0) {
            if le(si, 0x10, 4)? >= 0x24 {
                let attributes = le(si, le(si, 0x14, 2)? as usize + 0x20, 4)?;
                if attributes & 0x4000 != 0 {
                    return Err(COMPRESSED);
                }
                if attributes & 0x0044_1000 != 0 {
                    return Err("file content is not stored locally (cloud placeholder)");
                }
            }
        }
        if let Some(reparse) = self.attr(number, AT_REPARSE, "")? {
            let mut tag = [0u8; 4];
            if reparse.size >= 4 {
                self.read_attr(&reparse, 0, &mut tag)?;
            }
            match u32::from_le_bytes(tag) {
                0x8000_0017 => return Err(COMPRESSED), // WOF
                0xA000_000C | 0xA000_0003 => return Err("is a symbolic link or junction (not followed)"),
                0x8000_0013 => return Err("deduplicated NTFS files are not supported"),
                _ => {}
            }
        }
        Ok(())
    }

    /// Warns about a dirty volume or a hibernated Windows. False if the volume
    /// must not be written.
    fn check_state(&self) -> bool {
        let mut info = [0u8; 12];
        let mut clean = false;
        if let Ok(Some(a)) = self.attr(3, AT_VOLUME_INFO, "") {
            if a.resident && a.size >= 12 && self.read_attr(&a, 0, &mut info).is_ok() {
                clean = info[10] & 1 == 0;
                if !clean {
                    println!("NTFS warning: volume is marked dirty (not shut down cleanly or chkdsk pending), contents may be inconsistent");
                }
            }
        }
        let mut signature = [0u8; 4];
        if let Ok(Some(a)) = self.lookup("/hiberfil.sys").and_then(|(n, _)| self.attr(n, AT_DATA, "")) {
            if a.size >= 4 && a.flags & COMPRESSED_OR_ENCRYPTED == 0 && self.read_attr(&a, 0, &mut signature).is_ok()
                && [b"hibr", b"HIBR", b"wake", b"WAKE"].contains(&&signature)
            {
                println!("NTFS warning: Windows is hibernated or uses Fast Startup, contents may be stale (shut Windows down fully before relying on them)");
                clean = false;
            }
        }
        clean
    }
}

/// A changed record or index block, ready to be written.
struct Update {
    runs: Vec<Run>,
    offset: u64,
    data: Vec<u8>,
    protect: bool, // a record or index block with an update sequence array
}

/// Where the data of a file goes, and what its change needs besides.
struct Plan {
    runs: Vec<Run>,
    alloc: u64, // allocated size in bytes
    mapping: Option<Vec<u8>>, // the new mapping pairs array, if the runs changed
    bitmap: Option<Update>,
}

/// The mapping pairs array for `runs` (no holes).
fn encode_runs(runs: &[Run]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut previous = 0i64;
    for run in runs {
        let mut length = run.len.to_le_bytes().to_vec();
        while length.len() > 1 && length.last() == Some(&0) {
            length.pop();
        }
        if length.last().is_some_and(|&b| b >= 0x80) {
            length.push(0); // the length is signed
        }
        let delta = run.lcn as i64 - previous;
        previous = run.lcn as i64;
        let mut offset = delta.to_le_bytes().to_vec();
        while offset.len() > 1
            && (offset[offset.len() - 1] == 0 && offset[offset.len() - 2] < 0x80
                || offset[offset.len() - 1] == 0xFF && offset[offset.len() - 2] >= 0x80)
        {
            offset.pop();
        }
        out.push((offset.len() as u8) << 4 | length.len() as u8);
        out.extend_from_slice(&length);
        out.extend_from_slice(&offset);
    }
    out.push(0);
    out
}

fn put(b: &mut [u8], at: usize, value: u64) -> Result<()> {
    b.get_mut(at..at + 8).ok_or(DAMAGED)?.copy_from_slice(&value.to_le_bytes());
    Ok(())
}

/// The reverse of `fixup`, with the next sequence number.
fn protect(b: &mut [u8]) -> Result<()> {
    let (offset, count) = (le(b, 4, 2)? as usize, le(b, 6, 2)? as usize);
    if count != b.len() / 512 + 1 || offset % 2 != 0 || offset < 8 || offset + 2 * count > 510 {
        return Err(DAMAGED);
    }
    let next = match (le(b, offset, 2)? as u16).wrapping_add(1) {
        0 | 0xFFFF => 1,
        n => n,
    };
    let sequence = next.to_le_bytes();
    b[offset..offset + 2].copy_from_slice(&sequence);
    for i in 1..count {
        let at = i * 512 - 2;
        b.copy_within(at..at + 2, offset + 2 * i);
        b[at..at + 2].copy_from_slice(&sequence);
    }
    Ok(())
}

struct Index {
    alloc: Option<Attr>,
    block_size: u64,
    visits: u64,
    entries: Vec<(String, u64, u64)>,
}

impl FileSystem for Ntfs {
    fn name(&self) -> &'static str {
        "NTFS"
    }

    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let (number, record) = self.lookup(path)?;
        if le(&record, 0x16, 2)? & REC_IS_DIR == 0 {
            return Err("not a directory");
        }
        let mut out = Vec::new();
        for (name, reference, cached) in self.entries(number)? {
            if name == "." || (number == REC_ROOT && name.starts_with('$')) {
                continue;
            }
            let directory = self.entry_record(reference).and_then(|r| le(&r, 0x16, 2)).is_ok_and(|f| f & REC_IS_DIR != 0);
            let (kind, size) = if directory {
                (Kind::Directory, 0)
            } else {
                let data = self.attr(reference & REF_MASK, AT_DATA, "").ok().flatten();
                (Kind::File, data.map_or(cached, |d| d.size))
            };
            out.push(DirEntry { name, kind, size });
        }
        Ok(out)
    }

    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        const ONLY: &str = "NTFS: only an existing file can be overwritten";
        if !self.writable {
            return Err("read-only filesystem");
        }
        let (number, record) = self.lookup(path).map_err(|e| if e == "not found" { ONLY } else { e })?;
        // the first 24 records belong to NTFS itself
        if number < 24 || le(&record, 0x16, 2)? & REC_IS_DIR != 0 {
            return Err(ONLY);
        }
        self.check_special(number, &record)?;
        let a = self.attr(number, AT_DATA, "")?.ok_or("file has no data stream")?;
        if a.flags & (COMPRESSED_OR_ENCRYPTED | SPARSE_FLAG) != 0 || a.compression_unit != 0 {
            return Err(COMPRESSED);
        }
        if a.resident {
            return Err("NTFS: very small files (stored in the MFT) cannot be written yet");
        }
        if a.init != a.size {
            return Err("NTFS: partly initialized files cannot be written yet");
        }
        let size = data.len() as u64;
        // everything is checked and prepared before the first write
        let allocated = a.end_vcn.saturating_mul(self.cluster);
        let mut plan = if size > allocated {
            self.grow(&a, size)?
        } else {
            Plan { runs: a.runs.clone(), alloc: allocated, mapping: None, bitmap: None }
        };
        let changed = size != a.size || plan.mapping.is_some();
        let updates = if changed { self.resize(number, &record, size, &mut plan)? } else { Vec::new() };
        // new clusters are filled up with zeros
        let mut padded = data.to_vec();
        if size > allocated {
            padded.resize(plan.alloc as usize, 0);
        }
        self.write_runs(&plan.runs, 0, &padded)?;
        self.volume.flush()?;
        for update in updates {
            self.write_runs(&update.runs, update.offset, &update.data)?;
        }
        self.volume.flush()
    }

    fn sync(&mut self) -> Result<()> {
        self.volume.flush()
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        let (number, record) = self.lookup(path)?;
        if le(&record, 0x16, 2)? & REC_IS_DIR != 0 {
            return Err("is a directory");
        }
        self.check_special(number, &record)?;
        let data = self.attr(number, AT_DATA, "")?.ok_or("file has no data stream")?;
        if data.flags & COMPRESSED_OR_ENCRYPTED != 0
            || (!data.resident && data.compression_unit != 0 && data.flags & SPARSE_FLAG == 0)
        {
            return Err(COMPRESSED);
        }
        if data.size > MAX_FILE {
            return Err("file too large (limit 32 MiB)");
        }
        let mut out = alloc::vec![0; data.size as usize];
        self.read_attr(&data, 0, &mut out)?;
        Ok(out)
    }
}

/// Ok(None) means "this is not NTFS".
pub fn mount(volume: &Volume, writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
    const BOOT: &str = "damaged NTFS boot sector";
    if volume.sectors < 16 {
        return Ok(None);
    }
    let mut bs = [0u8; 512];
    volume.read(0, &mut bs)?;
    if &bs[3..11] != b"NTFS    " {
        return Ok(None);
    }
    let sector_bytes = le(&bs, 0x0B, 2)?;
    let raw = bs[0x0D] as u32;
    let per_cluster = match raw {
        0..=0x80 => raw as u64,
        244..=255 => 1 << (256 - raw), // negative exponent
        _ => 0,
    };
    let (total, mft_lcn) = (le(&bs, 0x28, 8)?, le(&bs, 0x30, 8)?);
    if bs[510..] != [0x55, 0xAA] || ![512, 1024, 2048, 4096].contains(&sector_bytes) || !per_cluster.is_power_of_two()
        || sector_bytes * per_cluster > 2 << 20 || total == 0 || total >> 48 != 0
    {
        return Err(BOOT);
    }
    let cluster = sector_bytes * per_cluster;
    // Positive: clusters per record. Negative: 2^-n bytes.
    let record_size = match bs[0x40] as i8 {
        n @ 1..=64 => n as u64 * cluster,
        n @ -16..=-1 => 1 << -n,
        _ => 0,
    };
    let bytes = (volume.sectors * 512).min(total * sector_bytes);
    let clusters = bytes / cluster;
    if !(1024..=65536).contains(&record_size) || !record_size.is_power_of_two() || mft_lcn >= clusters {
        return Err(BOOT);
    }
    let first_len = record_size.div_ceil(cluster);
    if first_len > clusters - mft_lcn {
        return Err(DAMAGED);
    }
    let mut fs = Ntfs {
        writable,
        volume: volume.clone(),
        bytes,
        clusters,
        sector_bytes: sector_bytes as usize,
        cluster,
        record_size: record_size as usize,
        mft: alloc::vec![Run { vcn: 0, len: first_len, lcn: mft_lcn }],
        mft_records: 1,
    };

    // Record 0 lies at the start of the MFT. Its first $DATA piece maps the MFT
    // far enough to reach $MFT's extension records, if any.
    const MFT: &str = "damaged $MFT";
    let record = fs.record(0)?;
    let a = find_in_record(&record, AT_DATA, "", None).filter(|a| a[8] != 0).ok_or(MFT)?;
    let mut data = Attr::default();
    fs.add_piece(a, &mut data, true)?;
    for pass in 0..2 {
        let covered = data.end_vcn.saturating_mul(cluster);
        fs.mft = core::mem::take(&mut data.runs);
        fs.mft_records = data.size.min(covered) / record_size;
        if pass == 0 {
            data = fs.attr(0, AT_DATA, "")?.ok_or(MFT)?;
            if data.resident || data.flags & COMPRESSED_OR_ENCRYPTED != 0 {
                return Err(MFT);
            }
        }
    }
    if fs.mft_records < 16 {
        return Err(MFT);
    }
    let root = fs.entry_record(REC_ROOT)?;
    if le(&root, 0x16, 2)? & REC_IS_DIR == 0 {
        return Err("damaged NTFS: no root directory");
    }
    let clean = fs.check_state();
    if writable {
        if !clean {
            return Err("NTFS: not writing to a dirty or hibernated volume, mount without -w");
        }
        println!("NTFS: only existing files can be overwritten (they may grow, never shrink their space)");
    }
    Ok(Some(Box::new(fs)))
}
