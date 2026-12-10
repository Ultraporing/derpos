//! The check of a whole DerpFS volume (`fsck`, and the system volume at every start, #62). Mounting only checks
//! the superblock and the root; this walks every tree node (checksum, own block, generation, level, record layout,
//! key order across nodes) and every extent reference, and compares the blocks in use with the free space bitmap of
//! the newest superblock. A block referenced twice, a used block marked free (a later write would overwrite it) or
//! a key out of order makes the volume damaged. Blocks marked used that nothing references (leaked) are only
//! counted: they waste space but cannot hurt. Nothing is written; the volume is hostile input like any other.

use super::*;

/// What the check found on a volume without damage.
pub struct Checked {
    pub label: String,
    pub nodes: u64,
    pub blocks: u64,
    pub leaked: u64,
}

/// No real volume has more nodes than this: the walk stops instead of running on forever.
const MAX_NODES: u64 = 1 << 26;
const OUT_OF_RANGE: &str = "damaged DerpFS volume (block out of range)";

struct Walk {
    seen: Vec<u8>,
    nodes: u64,
    blocks: u64,
    last: Option<Key>,
}

impl DerpFs {
    /// Notes blocks start..start+count as referenced.
    fn mark(&self, w: &mut Walk, start: u64, count: u64) -> Result<()> {
        if start < self.fixed || start >= self.total || count == 0 || count > self.total - start {
            return Err(OUT_OF_RANGE);
        }
        for b in start..start + count {
            if bit_get(&w.seen, b) {
                return Err("damaged DerpFS volume (a block is used twice)");
            }
            if !bit_get(&self.bits, b) {
                return Err("damaged DerpFS volume (a used block is marked free)");
            }
            bit_put(&mut w.seen, b, true);
        }
        w.blocks += count;
        Ok(())
    }

    /// Walks the subtree below one pointer. Every key in it must be >= `lo` and < `hi`.
    fn walk(&mut self, w: &mut Walk, at: (u64, u64), level: usize, lo: Option<Key>, hi: Option<Key>) -> Result<()> {
        w.nodes += 1;
        if w.nodes > MAX_NODES {
            return Err("damaged DerpFS volume (too many tree nodes)");
        }
        self.mark(w, at.0, 1)?;
        let slot = self.node_get(at.0, at.1, level)?;
        let n = self.node(slot);
        let count = nitems(n);
        if level == 0 {
            let mut extents: Vec<(u64, u64)> = Vec::new();
            let mut pos = HDR;
            for _ in 0..count {
                let (key, len) = (rdkey(n, pos), rd16(n, pos + 16));
                let in_range = lo.is_none_or(|l| key >= l) && hi.is_none_or(|h| key < h);
                if !in_range || w.last.is_some_and(|l| l >= key) {
                    return Err("damaged DerpFS volume (keys out of order)");
                }
                w.last = Some(key);
                if key.1 >> 56 == I_EXTENT {
                    let count = rd32(n, pos + 26) as u64;
                    if len != 16 || !(1..=MAX_EXTENT).contains(&count) {
                        return Err("damaged DerpFS volume (bad extent)");
                    }
                    extents.try_reserve(1).map_err(|_| NO_MEMORY)?;
                    extents.push((rd64(n, pos + 18), count));
                }
                pos += 18 + len;
            }
            return extents.into_iter().try_for_each(|(first, count)| self.mark(w, first, count));
        }
        let mut children: Vec<(Key, (u64, u64))> = Vec::new();
        children.try_reserve(count).map_err(|_| NO_MEMORY)?;
        children.extend((0..count).map(|i| (rdkey(n, ptr_at(i)), child_of(n, i))));
        if lo.is_some_and(|l| children[0].0 < l) || hi.is_some_and(|h| children[count - 1].0 >= h) {
            return Err("damaged DerpFS volume (keys out of order)");
        }
        for i in 0..count {
            let upper = children.get(i + 1).map(|c| c.0).or(hi);
            self.walk(w, children[i].1, level - 1, Some(children[i].0), upper)?;
        }
        Ok(())
    }

    fn check_all(&mut self) -> Result<Checked> {
        let mut w = Walk { seen: zeroed(self.bits.len())?, nodes: 0, blocks: 0, last: None };
        let root = (self.work.root, self.work.root_gen);
        self.walk(&mut w, root, self.work.height - 1, None, None)?;
        let leaked = (self.fixed..self.total).filter(|&b| bit_get(&self.bits, b) && !bit_get(&w.seen, b)).count();
        let end = self.label.iter().position(|&b| b == 0).unwrap_or(self.label.len());
        Ok(Checked {
            label: String::from_utf8_lossy(&self.label[..end]).into_owned(),
            nodes: w.nodes,
            blocks: w.blocks,
            leaked: leaked as u64,
        })
    }
}

/// Checks the whole volume read only. `Ok(None)`: it is not DerpFS.
pub fn check(volume: &Volume) -> Result<Option<Checked>> {
    let Some(mut fs) = mount::open(volume, true)? else { return Ok(None) };
    fs.writable = false; // the bitmaps are loaded for the comparison; nothing may be written
    fs.check_all().map(Some)
}

/// The label from a valid superblock, without the walk (`None`: not DerpFS or no valid superblock).
pub fn label(volume: &Volume) -> Option<String> {
    let fs = mount::open(volume, false).ok()??;
    let end = fs.label.iter().position(|&b| b == 0).unwrap_or(fs.label.len());
    Some(String::from_utf8_lossy(&fs.label[..end]).into_owned())
}
