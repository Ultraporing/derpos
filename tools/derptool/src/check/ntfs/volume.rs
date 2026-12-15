//! The volume: boot sector, MFT records, attributes, data runs and the upcase table.

use super::*;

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
        v.record = if size > 0 {
            size as u64 * v.cluster
        } else {
            // the shift comes from the disk: 64 and more is a damaged boot sector, not a size
            match 1u64.checked_shl(-(size as i32) as u32) {
                Some(bytes) => bytes,
                None => return fail("boot sector: record size".into()),
            }
        };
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

    pub(super) fn read_runs(&mut self, runs: &[Run], size: u64) -> R<Vec<u8>> {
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

    pub(super) fn collate_key(&mut self, name: &[u8]) -> R<Vec<u16>> {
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
