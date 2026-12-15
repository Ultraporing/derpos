//! Growing a directory index. A new entry goes into the leaf of the B+tree where its name sorts. If that node is
//! full, it is split: the middle entry moves up into the parent (with a pointer to the lower half), the upper half
//! goes into a new INDX block. A full parent is split the same way. A full root (which lives in the directory's file
//! record) moves its entries down into a new block and keeps a single pointer. New blocks come from the $I30 bitmap;
//! if none is free, $INDEX_ALLOCATION (and the bitmap) grow, or are created for a directory that still had only a root.
//!
//! Everything is computed in memory first; the result is a list of writes in a safe order and nothing touches the
//! disk before the caller starts writing them.

mod build;

use super::*;
use build::{alloc_attr, bitmap_attr, root_attr};
use core::cmp::Ordering;

const BAD: &str = "damaged NTFS directory index";

/// The first entry of an INDX block starts this far after the node header (at 0x18), so that it follows the update sequence array.
fn first_entry(block_size: usize) -> usize {
    align8(0x28 + 2 * (block_size / 512 + 1)) - 0x18
}

/// The child pointer of an entry.
fn child_of(e: &[u8]) -> Option<u64> {
    (e[12] & 1 != 0).then(|| u64::from_le_bytes(e[e.len() - 8..].try_into().unwrap_or([0; 8])))
}

/// The entry with its child pointer set (added if it had none).
fn with_child(e: &[u8], vcn: u64) -> Vec<u8> {
    let mut v = e.to_vec();
    if v[12] & 1 == 0 {
        v.extend_from_slice(&[0; 8]);
        v[12] |= 1;
        let length = v.len() as u16;
        v[8..10].copy_from_slice(&length.to_le_bytes());
    }
    let n = v.len();
    v[n - 8..].copy_from_slice(&vcn.to_le_bytes());
    v
}

/// The last entry of a node: no key, optionally a pointer to the subtree of the largest keys.
fn end_entry(child: Option<u64>) -> Vec<u8> {
    let mut v = alloc::vec![0; 16];
    v[8] = 16;
    v[12] = 2;
    match child {
        Some(vcn) => with_child(&v, vcn),
        None => v,
    }
}

fn total(entries: &[Vec<u8>]) -> usize {
    entries.iter().map(|e| e.len()).sum()
}

/// The entries of an index node (`node` starts at the node header), the last one is the end entry.
fn parse_entries(node: &[u8]) -> Result<Vec<Vec<u8>>> {
    let (first, end) = (le(node, 0, 4)? as usize, le(node, 4, 4)? as usize);
    if first < 16 || end > node.len() || first > end {
        return Err(BAD);
    }
    let (mut out, mut at) = (Vec::new(), first);
    loop {
        let header = get(&node[..end], at, 16)?;
        let (len, flags) = (le(header, 8, 2)? as usize, header[12]);
        if len < 16 || len % 8 != 0 || (flags & 1 != 0 && len < 24) {
            return Err(BAD);
        }
        out.push(get(&node[..end], at, len)?.to_vec());
        if flags & 2 != 0 {
            return Ok(out);
        }
        at += len;
    }
}

fn entry_name(e: &[u8]) -> Result<Vec<u16>> {
    let key = get(e, 16, le(e, 10, 2)? as usize)?;
    Ok(get(key, 0x42, le(key, 0x40, 1)? as usize * 2)?
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect())
}

/// One node on the way from the root down to the leaf.
struct Level {
    block: Option<u64>, // INDX block number; None for the root
    buffer: Vec<u8>,    // the block with the update sequence applied; empty for the root
    entries: Vec<Vec<u8>>,
    at: usize, // the entry the new name sorts before
}

/// The blocks of the index allocation, as they are while the change is planned.
struct Space {
    block_size: u64,
    unit: u64,
    runs: Vec<Run>,
    blocks: u64,
    used: Vec<u8>, // the $I30 bitmap
    resident: bool,
    dirty: bool,    // the bitmap changed
    extended: bool, // the allocation grew
    avoid: Vec<(u64, u64)>,
    updates: Vec<Update>, // changes of the volume's cluster bitmap
}

impl Space {
    fn vcn(&self, block: u64) -> u64 {
        block * self.block_size / self.unit
    }
}

impl Ntfs {
    /// A free block of the index allocation, which grows if there is none.
    fn take_block(&self, s: &mut Space) -> Result<u64> {
        if !s.resident {
            return Err("NTFS: this directory's index bitmap is not resident, the index cannot grow");
        }
        s.dirty = true;
        let free = (0..s.blocks).find(|&i| s.used.get(i as usize / 8).is_some_and(|b| b >> (i % 8) & 1 == 0));
        if let Some(i) = free {
            s.used[i as usize / 8] |= 1 << (i % 8);
            return Ok(i);
        }
        if s.block_size < self.cluster || s.block_size % self.cluster != 0 {
            return Err("NTFS: the index blocks are smaller than a cluster, the index cannot grow");
        }
        let number = s.blocks;
        let need = s.block_size / self.cluster;
        let near = s.runs.last().map_or(0, |r| r.lcn + r.len);
        let (pieces, update) = self.allocate_avoiding(need, near, &s.avoid)?;
        s.updates.push(update);
        let mut vcn = s.blocks * need;
        for (lcn, len) in pieces {
            s.avoid.push((lcn, len));
            match s.runs.last_mut() {
                Some(r) if r.lcn != SPARSE && r.lcn + r.len == lcn => r.len += len,
                _ => s.runs.push(Run { vcn, len, lcn }),
            }
            vcn += len;
        }
        s.blocks += 1;
        s.extended = true;
        while number as usize / 8 >= s.used.len() {
            s.used.extend_from_slice(&[0; 8]);
        }
        s.used[number as usize / 8] |= 1 << (number % 8);
        Ok(number)
    }

    /// Plans the insertion of `entry` (a leaf entry for the file called `name`) into the index of `directory`. The
    /// returned writes are in the order they have to be made; `avoid` lists clusters that are taken already.
    pub(super) fn index_insert(
        &self,
        directory: u64,
        record: &[u8],
        name: &[u16],
        upcase: &[u16],
        entry: Vec<u8>,
        avoid: &[(u64, u64)],
    ) -> Result<Vec<Update>> {
        let root = find_in_record(record, AT_INDEX_ROOT, "$I30", None).filter(|a| a[8] == 0).ok_or(BAD)?;
        let value = get(root, le(root, 0x14, 2)? as usize, le(root, 0x10, 4)? as usize)?;
        if le(value, 0, 4)? != 0x30 || le(value, 4, 4)? != 1 {
            return Err("NTFS: unusual directory index (collation rule)");
        }
        let block_size = le(value, 8, 4)?;
        if !(512..=65536).contains(&block_size) || !block_size.is_power_of_two() || le(value, 16, 4)? != 0x10 {
            return Err(BAD);
        }
        let unit = if block_size >= self.cluster { self.cluster } else { 512 };
        let alloc = self.attr(directory, AT_INDEX_ALLOC, "$I30")?;
        let bitmap = self.attr(directory, AT_BITMAP, "$I30")?;
        let mut space = Space {
            block_size,
            unit,
            runs: Vec::new(),
            blocks: 0,
            used: alloc::vec![0; 8],
            resident: true,
            dirty: false,
            extended: false,
            avoid: avoid.to_vec(),
            updates: Vec::new(),
        };
        match (&alloc, &bitmap) {
            (Some(a), Some(b)) => {
                if a.resident
                    || a.flags != 0
                    || a.size > 64 << 20
                    || a.size % block_size != 0
                    || b.size > 1 << 16
                    || a.runs.iter().map(|r| r.len).sum::<u64>() * self.cluster != a.size
                    || a.runs.iter().any(|r| r.lcn == SPARSE)
                {
                    return Err("NTFS: unusual directory index allocation");
                }
                space.runs = a.runs.clone();
                space.blocks = a.size / block_size;
                space.resident = b.resident;
                space.used = alloc::vec![0; b.size as usize];
                self.read_attr(b, 0, &mut space.used)?;
            }
            (None, None) => {}
            _ => return Err(BAD),
        }

        // down to the leaf
        let node = value.get(16..).ok_or(BAD)?;
        let first_entries = parse_entries(node)?;
        let old_sum = total(&first_entries);
        let mut levels = alloc::vec![Level { block: None, buffer: Vec::new(), entries: first_entries, at: 0 }];
        let mut depth = 0;
        loop {
            depth += 1;
            if depth > MAX_DEPTH {
                return Err(BAD);
            }
            let level = levels.last_mut().ok_or(BAD)?;
            let mut at = level.entries.len() - 1;
            for (i, e) in level.entries.iter().enumerate() {
                if e[12] & 2 != 0 {
                    break;
                }
                match collate(name, &entry_name(e)?, upcase) {
                    Ordering::Equal => return Err("file exists"),
                    Ordering::Less => {
                        at = i;
                        break;
                    }
                    Ordering::Greater => {}
                }
            }
            level.at = at;
            let Some(vcn) = child_of(&level.entries[at]) else { break };
            let offset = vcn
                .checked_mul(unit)
                .filter(|o| o % block_size == 0 && o + block_size <= space.blocks * block_size)
                .ok_or(BAD)?;
            let number = offset / block_size;
            if space.used.get(number as usize / 8).is_none_or(|b| b >> (number % 8) & 1 == 0) {
                return Err(BAD);
            }
            let mut buffer = alloc::vec![0; block_size as usize];
            self.read_attr(alloc.as_ref().ok_or(BAD)?, offset, &mut buffer)?;
            if le(&buffer, 0x10, 8)? != vcn {
                return Err(BAD);
            }
            fixup(&mut buffer, b"INDX")?;
            let entries = parse_entries(&buffer[0x18..])?;
            levels.push(Level { block: Some(number), buffer, entries, at: 0 });
        }

        // in: the entry, and the pointer the entry at the same place gets (after a split below)
        let mut pending = Some((entry, None::<u64>));
        let mut fresh: Vec<(u64, Vec<Vec<u8>>, bool)> = Vec::new();
        let mut changed: Vec<usize> = Vec::new();
        let capacity = (block_size as usize).saturating_sub(0x18 + first_entry(block_size as usize));
        let root_capacity = old_sum + (le(record, 0x1C, 4)? as usize).saturating_sub(le(record, 0x18, 4)? as usize);
        let mut k = levels.len() - 1;
        loop {
            let (new, repoint) = pending.take().ok_or(BAD)?;
            let level = &mut levels[k];
            if let Some(vcn) = repoint {
                level.entries[level.at] = with_child(&level.entries[level.at], vcn);
            }
            level.entries.insert(level.at, new);
            changed.push(k);
            if total(&level.entries) <= if k == 0 { root_capacity } else { capacity } {
                break;
            }
            if k == 0 {
                // the root moves down into a block of its own
                let number = self.take_block(&mut space)?;
                let children = level.entries.iter().any(|e| child_of(e).is_some());
                let entries = core::mem::take(&mut level.entries);
                level.entries = alloc::vec![end_entry(Some(space.vcn(number)))];
                fresh.push((number, entries, children));
                break;
            }
            // split: the lower half stays, the middle entry moves up, the upper half is a new block
            let n = level.entries.len();
            if n < 3 {
                return Err(BAD);
            }
            let (mut sum, mut middle) = (0, 1);
            let half = total(&level.entries) / 2;
            for (i, e) in level.entries.iter().enumerate() {
                sum += e.len();
                if sum >= half {
                    middle = i;
                    break;
                }
            }
            let middle = middle.clamp(1, n - 2);
            let upper = level.entries.split_off(middle + 1);
            let mid = level.entries.pop().ok_or(BAD)?;
            level.entries.push(end_entry(child_of(&mid)));
            let number = self.take_block(&mut space)?;
            fresh.push((number, upper, child_of(&mid).is_some()));
            let own = space.vcn(level.block.ok_or(BAD)?);
            pending = Some((with_child(&mid, own), Some(space.vcn(number))));
            k -= 1;
        }

        // the writes: clusters, new blocks, the directory record, then the changed blocks from the top down
        let mut updates = core::mem::take(&mut space.updates);
        let runs = space.runs.clone();
        for (number, entries, children) in &fresh {
            let data = self.build_block(None, block_size as usize, space.vcn(*number), entries, *children)?;
            updates.push(Update { runs: runs.clone(), offset: number * block_size, data, protect: false });
        }
        if changed.contains(&0) || space.extended || space.dirty {
            let new_root = root_attr(root, &levels[0].entries)?;
            let new_alloc = space.extended.then(|| alloc_attr(&space.runs, space.blocks, block_size, self.cluster));
            let new_bitmap = space.dirty.then(|| bitmap_attr(&space.used));
            let data = self.rebuild_record(record, new_root, new_alloc, new_bitmap)?;
            updates.push(Update {
                runs: self.mft.clone(),
                offset: directory * self.record_size as u64,
                data,
                protect: false,
            });
        }
        changed.sort_unstable();
        changed.dedup();
        for k in changed.into_iter().filter(|&k| k > 0) {
            let level = &levels[k];
            let number = level.block.ok_or(BAD)?;
            let children = level.entries.iter().any(|e| child_of(e).is_some());
            let data = self.build_block(
                Some(&level.buffer),
                block_size as usize,
                space.vcn(number),
                &level.entries,
                children,
            )?;
            updates.push(Update { runs: runs.clone(), offset: number * block_size, data, protect: false });
        }
        Ok(updates)
    }
}
