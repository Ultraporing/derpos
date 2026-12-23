//! The directory entries of one file, in $INDEX_ROOT and the INDX blocks: taken out (delete, rename) or given
//! another spelling.

use super::*;

pub(super) const INTERIOR: &str = "NTFS: this file's directory entry cannot be removed yet";

#[derive(Clone, Copy)]
pub(super) enum Change<'a> {
    /// Leaf entries only.
    Remove,
    /// A name of the same length.
    Respell(&'a [u16]),
}

/// What a change of entries takes: nothing is written yet.
pub(super) struct Entries {
    pub(super) updates: Vec<Update>,
    pub(super) found: usize,
    /// The key ($FILE_NAME value) of an entry whose name is not a DOS one.
    pub(super) key: Option<Vec<u8>>,
}

/// Changes the entries of file `number` in the index node whose header starts at `node` of `buffer`, those with one
/// of `names` (all if empty). Returns the bytes removed.
fn change_node(
    buffer: &mut Vec<u8>,
    node: usize,
    number: u64,
    names: &[&[u16]],
    change: Change,
    out: &mut Entries,
) -> Result<usize> {
    let mut at = Vec::new();
    Ntfs::matches(buffer.get(node..).ok_or(DAMAGED)?, node, number, &mut at)?;
    at.sort_unstable_by(|a, b| b.cmp(a));
    let mut removed = 0;
    for entry in at {
        let length = le(buffer, entry + 8, 2)? as usize;
        let key = get(buffer, entry + 16, le(buffer, entry + 10, 2)? as usize)?;
        let units: Vec<u16> = get(key, 0x42, le(key, 0x40, 1)? as usize * 2)?
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        if !names.is_empty() && !names.contains(&&units[..]) {
            continue;
        }
        if le(key, 0x41, 1)? != 2 {
            out.key = Some(key.to_vec());
        }
        out.found += 1;
        match change {
            Change::Remove => {
                if buffer.get(entry + 12).is_none_or(|f| f & 1 != 0) || entry + length > buffer.len() {
                    return Err(INTERIOR);
                }
                buffer.drain(entry..entry + length);
                removed += length;
            }
            Change::Respell(new) => {
                if new.len() != units.len() {
                    return Err(DAMAGED);
                }
                for (i, unit) in new.iter().enumerate() {
                    let from = entry + 16 + 0x42 + 2 * i;
                    buffer.get_mut(from..from + 2).ok_or(DAMAGED)?.copy_from_slice(&unit.to_le_bytes());
                }
            }
        }
    }
    Ok(removed)
}

impl Ntfs {
    pub(super) fn change_entries(
        &self,
        directory: u64,
        mut drecord: Vec<u8>,
        number: u64,
        names: &[&[u16]],
        change: Change,
    ) -> Result<Entries> {
        let mut out = Entries { updates: Vec::new(), found: 0, key: None };
        let root = find_in_record(&drecord, AT_INDEX_ROOT, "$I30", None).filter(|a| a[8] == 0).ok_or(DAMAGED)?;
        let root_at = root.as_ptr() as usize - drecord.as_ptr() as usize;
        let value_at = root_at + le(root, 0x14, 2)? as usize;
        let removed = change_node(&mut drecord, value_at + 16, number, names, change, &mut out)?;
        if out.found != 0 {
            if removed != 0 {
                drecord.resize(self.record_size, 0);
                let drop = |d: &mut Vec<u8>, at: usize, width: usize| -> Result<()> {
                    let v = le(d, at, width)?.checked_sub(removed as u64).ok_or(DAMAGED)?;
                    d[at..at + width].copy_from_slice(&v.to_le_bytes()[..width]);
                    Ok(())
                };
                for (at, width) in
                    [(root_at + 4, 4), (root_at + 0x10, 4), (value_at + 20, 4), (value_at + 24, 4), (0x18, 4)]
                {
                    drop(&mut drecord, at, width)?;
                }
            }
            protect(&mut drecord)?;
            out.updates.push(Update {
                runs: self.mft.clone(),
                offset: directory * self.record_size as u64,
                data: drecord,
                protect: false,
            });
        }
        let Some(alloc) = self.attr(directory, AT_INDEX_ALLOC, "$I30")? else { return Ok(out) };
        let root = self.attr(directory, AT_INDEX_ROOT, "$I30")?.ok_or(DAMAGED)?;
        let block_size = le(&root.value, 8, 4)?;
        let used = self.attr(directory, AT_BITMAP, "$I30")?.ok_or(DAMAGED)?;
        if !(512..=65536).contains(&block_size)
            || !block_size.is_power_of_two()
            || alloc.resident
            || alloc.size > 64 << 20
            || used.size > 1 << 16
        {
            return Err(DAMAGED);
        }
        let mut flags = alloc::vec![0; used.size as usize];
        self.read_attr(&used, 0, &mut flags)?;
        for i in 0..alloc.size / block_size {
            if flags.get(i as usize / 8).is_none_or(|b| b >> (i % 8) & 1 == 0) {
                continue;
            }
            let mut block = alloc::vec![0; block_size as usize];
            self.read_attr(&alloc, i * block_size, &mut block)?;
            fixup(&mut block, b"INDX")?;
            let before = out.found;
            let removed = change_node(&mut block, 0x18, number, names, change, &mut out)?;
            if out.found == before {
                continue;
            }
            block.resize(block_size as usize, 0);
            let total = le(&block, 0x1C, 4)?.checked_sub(removed as u64).ok_or(DAMAGED)?;
            block[0x1C..0x20].copy_from_slice(&(total as u32).to_le_bytes());
            protect(&mut block)?;
            out.updates.push(Update { runs: alloc.runs.clone(), offset: i * block_size, data: block, protect: false });
        }
        Ok(out)
    }
}

/// Are the entries of file `number` with one of `names` still in leaves in the planned records and index blocks?
pub(super) fn stay_leaves(updates: &[Update], number: u64, names: &[&[u16]]) -> Result<bool> {
    for update in updates {
        let mut data = update.data.clone();
        let node = match data.get(..4) {
            Some(b"INDX") => {
                fixup(&mut data, b"INDX")?;
                0x18
            }
            Some(b"FILE") => {
                fixup(&mut data, b"FILE")?;
                let Some(root) = find_in_record(&data, AT_INDEX_ROOT, "$I30", None).filter(|a| a[8] == 0) else {
                    continue;
                };
                root.as_ptr() as usize - data.as_ptr() as usize + le(root, 0x14, 2)? as usize + 16
            }
            _ => continue, // bits of a bitmap
        };
        let mut out = Entries { updates: Vec::new(), found: 0, key: None };
        match change_node(&mut data, node, number, names, Change::Remove, &mut out) {
            Err(INTERIOR) => return Ok(false),
            other => other?,
        };
    }
    Ok(true)
}
