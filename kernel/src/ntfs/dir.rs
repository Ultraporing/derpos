//! Directory walking, path lookup and the state checks.

use super::*;
use crate::fs::Walk;

impl Ntfs {
    /// Walks one index node in order: subnode first, then the entry.
    pub(super) fn walk(&self, ix: &mut Index, node: &[u8], depth: u32) -> Result<()> {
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

    pub(super) fn walk_child(&self, ix: &mut Index, vcn: u64, depth: u32) -> Result<()> {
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
            let Some(offset) =
                vcn.checked_mul(unit).filter(|o| o.checked_add(size).is_some_and(|end| end <= alloc.size))
            else {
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
    pub(super) fn entries(&self, directory: u64) -> Result<Vec<(String, u64, u64)>> {
        const BAD: &str = "damaged NTFS directory index";
        let root = self.attr(directory, AT_INDEX_ROOT, "$I30")?.ok_or("not a directory")?;
        if !root.resident || root.value.len() < 0x20 || le(&root.value, 0, 4)? != 0x30 {
            return Err(BAD);
        }
        let alloc = self.attr(directory, AT_INDEX_ALLOC, "$I30")?;
        let block_size = le(&root.value, 8, 4)?;
        if !(512..=65536).contains(&block_size)
            || !block_size.is_power_of_two()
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
    pub(super) fn lookup(&self, path: &str) -> Result<(u64, Vec<u8>)> {
        let mut reference = REC_ROOT;
        let mut record = self.entry_record(reference)?;
        let mut walk = Walk::new(REC_ROOT & REF_MASK);
        for part in path.split('/').filter(|p| !p.is_empty()) {
            if le(&record, 0x16, 2)? & REC_IS_DIR == 0 {
                return Err("not a directory");
            }
            let folded = |s: &str| s.chars().flat_map(char::to_uppercase).collect::<String>();
            let wanted = folded(part);
            // an exact match wins: a folder can hold `A` and `a` (case sensitive directories), and the first one in
            // the index is not necessarily the one asked for
            let entries = self.entries(reference & REF_MASK)?;
            let exact = entries.iter().find(|e| e.0 == part);
            reference = exact.or_else(|| entries.iter().find(|e| folded(&e.0) == wanted)).ok_or("not found")?.1;
            walk.enter(reference & REF_MASK)?;
            record = self.entry_record(reference)?;
        }
        Ok((reference & REF_MASK, record))
    }

    /// Refuses files whose unnamed $DATA is not their real content.
    pub(super) fn check_special(&self, number: u64, record: &[u8]) -> Result<()> {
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
    pub(super) fn check_state(&self) -> bool {
        let mut info = [0u8; 12];
        let mut clean = false;
        if let Ok(Some(a)) = self.attr(3, AT_VOLUME_INFO, "") {
            if a.resident && a.size >= 12 && self.read_attr(&a, 0, &mut info).is_ok() {
                clean = info[10] & 1 == 0;
                if !clean {
                    println!(
                        "NTFS warning: volume is marked dirty (not shut down cleanly or chkdsk pending), contents may be inconsistent"
                    );
                }
            }
        }
        let mut signature = [0u8; 4];
        if let Ok(Some(a)) = self.lookup("/hiberfil.sys").and_then(|(n, _)| self.attr(n, AT_DATA, "")) {
            if a.size >= 4
                && a.flags & COMPRESSED_OR_ENCRYPTED == 0
                && self.read_attr(&a, 0, &mut signature).is_ok()
                && [b"hibr", b"HIBR", b"wake", b"WAKE"].contains(&&signature)
            {
                println!(
                    "NTFS warning: Windows is hibernated or uses Fast Startup, contents may be stale (shut Windows down fully before relying on them)"
                );
                clean = false;
            }
        }
        // record 2 is $LogFile: only its two restart pages are needed
        let mut log = alloc::vec![0u8; 8192];
        let read = match self.attr(2, AT_DATA, "") {
            Ok(Some(a)) if a.size >= 8192 && a.flags & COMPRESSED_OR_ENCRYPTED == 0 => {
                self.read_attr(&a, 0, &mut log).is_ok()
            }
            _ => false,
        };
        if !read || !super::logfile::clean(&log) {
            println!(
                "NTFS warning: the log ($LogFile) holds changes that are not written yet (let Windows mount and eject it)"
            );
            clean = false;
        }
        clean
    }
}
