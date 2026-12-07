//! Reading: byte and run-mapped streams, attribute pieces, MFT records.

use super::*;

impl Ntfs {
    pub(super) fn read_bytes(&self, mut offset: u64, mut out: &mut [u8]) -> Result<()> {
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
    pub(super) fn read_runs(&self, runs: &[Run], mut offset: u64, mut out: &mut [u8]) -> Result<()> {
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

    /// Decodes a mapping pairs array starting at `vcn`; returns the next VCN.
    pub(super) fn decode_runs(&self, p: &[u8], mut vcn: u64, runs: &mut Vec<Run>) -> Result<u64> {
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
    pub(super) fn add_piece(&self, a: &[u8], out: &mut Attr, first: bool) -> Result<()> {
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

    pub(super) fn record(&self, number: u64) -> Result<Vec<u8>> {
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
        if first < 0x18
            || first % 8 != 0
            || used > self.record_size
            || first + 8 > used
            || (le(&b, 4, 2)? >= 0x30 && le(&b, 0x2C, 4)? != number & 0xFFFF_FFFF)
        {
            return Err("damaged MFT record");
        }
        Ok(b)
    }

    pub(super) fn read_attr(&self, a: &Attr, offset: u64, out: &mut [u8]) -> Result<()> {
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
    pub(super) fn attr(&self, number: u64, kind: u32, name: &str) -> Result<Option<Attr>> {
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
    pub(super) fn entry_record(&self, reference: u64) -> Result<Vec<u8>> {
        let record = self.record(reference & REF_MASK)?;
        if reference >> 48 != 0 && le(&record, 0x10, 2)? != reference >> 48 {
            return Err("stale directory entry");
        }
        if le(&record, 0x20, 8)? & REF_MASK != 0 {
            return Err("damaged MFT record");
        }
        Ok(record)
    }
}
