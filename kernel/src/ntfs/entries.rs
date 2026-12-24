//! The directory entries of one file wherever they are, in $INDEX_ROOT and the INDX blocks: found, or given another
//! spelling.

use super::*;

#[derive(Clone, Copy)]
pub(super) enum Change<'a> {
    /// Only count them.
    Find,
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
/// of `names` (all if empty).
fn change_node(
    buffer: &mut [u8],
    node: usize,
    number: u64,
    names: &[&[u16]],
    change: Change,
    out: &mut Entries,
) -> Result<bool> {
    let mut at = Vec::new();
    Ntfs::matches(buffer.get(node..).ok_or(DAMAGED)?, node, number, &mut at)?;
    let mut changed = false;
    for entry in at {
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
        if let Change::Respell(new) = change {
            if new.len() != units.len() {
                return Err(DAMAGED);
            }
            for (i, unit) in new.iter().enumerate() {
                let from = entry + 16 + 0x42 + 2 * i;
                buffer.get_mut(from..from + 2).ok_or(DAMAGED)?.copy_from_slice(&unit.to_le_bytes());
            }
            changed = true;
        }
    }
    Ok(changed)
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
        let value_at = root.as_ptr() as usize - drecord.as_ptr() as usize + le(root, 0x14, 2)? as usize;
        if change_node(&mut drecord, value_at + 16, number, names, change, &mut out)? {
            protect(&mut drecord)?;
            out.updates.push(self.record_update(directory, drecord));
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
            if change_node(&mut block, 0x18, number, names, change, &mut out)? {
                protect(&mut block)?;
                let runs = alloc.runs.clone();
                out.updates.push(Update { runs, offset: i * block_size, data: block, protect: false });
            }
        }
        Ok(out)
    }
}
