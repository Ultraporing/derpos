//! Positional operations: write at an offset and set length.

use super::*;

impl Writer {
    /// The inode of a regular file that may be changed in place.
    pub(super) fn file_node(&self, tx: &Tx, path: &str) -> Result<Node> {
        let (dir, name) = self.parent(tx, path)?;
        let number = self.find(tx, &dir, name)?.ok_or("not found")?;
        let node = self.load(tx, number)?;
        match node.kind() {
            TYPE_FILE => {}
            TYPE_DIR => return Err("is a directory"),
            _ => return Err("not a regular file"),
        }
        if number < self.first_inode || node.links() == 0 {
            return Err(DAMAGED);
        }
        if node.flags() & FROZEN != 0 {
            return Err("file is protected (immutable, append-only, encrypted or similar)");
        }
        if node.flags() & EXTENTS == 0 {
            return Err("block-mapped (pre-ext4) files cannot be changed");
        }
        Ok(node)
    }

    /// Replaces the file blocks of `new` in `extents` (splitting what it overlaps) and merges neighbours.
    pub(super) fn splice(extents: &mut Vec<Extent>, new: Extent) {
        let (ns, ne) = (new.logical, new.logical + new.length);
        let mut out: Vec<Extent> = Vec::with_capacity(extents.len() + 2);
        let mut inserted = false;
        for &x in extents.iter() {
            let (xs, xe) = (x.logical, x.logical + x.length);
            if xe <= ns {
                out.push(x);
                continue;
            }
            if !inserted && xs >= ne {
                out.push(new);
                inserted = true;
            }
            if xs >= ne {
                out.push(x);
                continue;
            }
            if xs < ns {
                out.push(Extent { length: ns - xs, ..x });
            }
            if !inserted {
                out.push(new);
                inserted = true;
            }
            if xe > ne {
                out.push(Extent { logical: ne, physical: x.physical + (ne - xs), length: xe - ne, ..x });
            }
        }
        if !inserted {
            out.push(new);
        }
        extents.clear();
        for x in out {
            let max = if x.unwritten { 32767 } else { 32768 };
            match extents.last_mut() {
                Some(l)
                    if l.unwritten == x.unwritten
                        && l.logical + l.length == x.logical
                        && l.physical + l.length == x.physical
                        && l.length + x.length <= max =>
                {
                    l.length += x.length
                }
                _ => extents.push(x),
            }
        }
    }

    /// Installs a changed extent list: new tree, old tree blocks freed, block count updated.
    pub(super) fn replace_tree(
        &self,
        tx: &mut Tx,
        node: &mut Node,
        extents: &[Extent],
        old_index: Vec<u64>,
        goal: u32,
    ) -> Result<()> {
        let leaves = self.build_tree(tx, node, extents, goal)?;
        for block in old_index {
            self.release(tx, block, 1)?;
        }
        let blocks: u64 = extents.iter().map(|x| x.length).sum();
        node.set_blocks(blocks + leaves + (node.xattr_block() != 0) as u64, self.bs());
        Ok(())
    }

    /// Touches the inode and stores it if anything changed.
    pub(super) fn finish_node(&self, tx: &mut Tx, mut node: Node, before: &[u8]) -> Result<()> {
        node.touch(self.time, true);
        if node.raw != before {
            self.store(tx, &mut node)?;
        }
        Ok(())
    }

    pub(super) fn plan_write_at<'a>(&self, tx: &mut Tx<'a>, path: &str, offset: u64, data: &'a [u8]) -> Result<()> {
        const TOO_BIG: &str = "file too large";
        let mut node = self.file_node(tx, path)?;
        if data.is_empty() {
            return Ok(());
        }
        if data.len() > MAX_WRITE {
            return Err("write too large (limit 32 MiB per call)");
        }
        let before = node.raw.clone();
        let bs = self.bs() as u64;
        let end = offset.checked_add(data.len() as u64).ok_or(TOO_BIG)?;
        let (first, last) = (offset / bs, (end - 1) / bs);
        if last >= u32::MAX as u64 {
            return Err(TOO_BIG);
        }
        let goal = self.goal_of(&node);
        let (mut extents, index) = self.extents(tx, &node)?;

        // Pieces of [first, last]: (logical, physical, length, already written). Holes get physical = u64::MAX.
        let mut pieces: Vec<(u64, u64, u64, bool)> = Vec::new();
        let mut cursor = first;
        let skip = extents.partition_point(|x| x.logical + x.length <= first);
        for x in &extents[skip..] {
            if x.logical > last {
                break;
            }
            if x.logical > cursor {
                pieces.push((cursor, u64::MAX, x.logical - cursor, false));
                cursor = x.logical;
            }
            let stop = (x.logical + x.length).min(last + 1);
            pieces.push((cursor, x.physical + (cursor - x.logical), stop - cursor, !x.unwritten));
            cursor = stop;
        }
        if cursor <= last {
            pieces.push((cursor, u64::MAX, last + 1 - cursor, false));
        }
        let missing: u64 = pieces.iter().filter(|p| p.1 == u64::MAX).map(|p| p.2).sum();
        let mut fresh = self.allocate(tx, missing, goal)?.into_iter();
        let mut run = (0u64, 0u64);
        let mut resolved: Vec<(u64, u64, u64, bool)> = Vec::new();
        for &(logical, physical, length, written) in &pieces {
            if physical != u64::MAX {
                resolved.push((logical, physical, length, written));
                continue;
            }
            let (mut at, mut left) = (logical, length);
            while left > 0 {
                if run.1 == 0 {
                    run = fresh.next().ok_or(DAMAGED)?;
                }
                let n = left.min(run.1);
                resolved.push((at, run.0, n, false));
                run = (run.0 + n, run.1 - n);
                at += n;
                left -= n;
            }
        }
        for &(logical, physical, length, written) in &resolved {
            if physical.saturating_add(length) > self.ext.blocks
                || (physical..physical + length).any(|b| self.is_reserved(b))
            {
                return Err(DAMAGED);
            }
            if !written {
                Self::splice(&mut extents, Extent { logical, physical, length, unwritten: false });
            }
        }
        let changed = resolved.iter().any(|p| !p.3);

        // Blocks the write covers completely go straight from `data`; the (at most two) others are rebuilt.
        let full_from = if offset % bs == 0 { first } else { first + 1 };
        let full_to = if end % bs == 0 { last + 1 } else { last };
        for &(logical, physical, length, _) in &resolved {
            let (a, b) = (logical.max(full_from), (logical + length).min(full_to));
            if a < b {
                tx.data.push((physical + (a - logical), &data[(a * bs - offset) as usize..(b * bs - offset) as usize]));
            }
        }
        let mut partial = Vec::new();
        if offset % bs != 0 || (first == last && end % bs != 0) {
            partial.push(first);
        }
        if end % bs != 0 && last != first {
            partial.push(last);
        }
        for b in partial {
            let &(logical, physical, _, written) =
                resolved.iter().find(|p| p.0 <= b && b < p.0 + p.2).ok_or(DAMAGED)?;
            let block = physical + (b - logical);
            let mut buf = if written { self.ext.block(block)? } else { alloc::vec![0u8; self.bs()] };
            let (from, to) = (offset.max(b * bs), end.min((b + 1) * bs));
            buf[(from - b * bs) as usize..(to - b * bs) as usize]
                .copy_from_slice(&data[(from - offset) as usize..(to - offset) as usize]);
            tx.owned.push((block, buf));
        }

        if changed {
            self.replace_tree(tx, &mut node, &extents, index, goal)?;
        }
        if end > node.size() {
            node.set_size(end);
        }
        // Like Linux: changed content drops set-user-ID and set-group-ID.
        let mut mode = node.mode() & !0o4000;
        if mode & 0o010 != 0 {
            mode &= !0o2000;
        }
        wr16(&mut node.raw, 0, mode);
        self.finish_node(tx, node, &before)
    }

    pub(super) fn plan_set_len(&self, tx: &mut Tx, path: &str, len: u64) -> Result<()> {
        let mut node = self.file_node(tx, path)?;
        let old = node.size();
        if len == old {
            return Ok(());
        }
        let before = node.raw.clone();
        let bs = self.bs() as u64;
        if len > old {
            if len.div_ceil(bs) >= u32::MAX as u64 {
                return Err("file too large");
            }
            node.set_size(len);
            return self.finish_node(tx, node, &before);
        }
        let keep = len.div_ceil(bs);
        let goal = self.goal_of(&node);
        let (extents, index) = self.extents(tx, &node)?;
        if len % bs != 0 {
            // Stale bytes behind the new end must not come back when the file grows again.
            let b = keep - 1;
            if let Some(x) =
                extents.iter().find(|x| x.logical <= b && b < x.logical + x.length).filter(|x| !x.unwritten)
            {
                let block = x.physical + (b - x.logical);
                let mut buf = self.ext.block(block)?;
                buf[(len % bs) as usize..].fill(0);
                tx.owned.push((block, buf));
            }
        }
        let mut kept = Vec::new();
        let mut freed = Vec::new();
        for &x in &extents {
            if x.logical >= keep {
                freed.push((x.physical, x.length));
            } else if x.logical + x.length > keep {
                let n = keep - x.logical;
                freed.push((x.physical + n, x.length - n));
                kept.push(Extent { length: n, ..x });
            } else {
                kept.push(x);
            }
        }
        if !freed.is_empty() {
            // New tree first, so its blocks cannot be ones that are freed here.
            self.replace_tree(tx, &mut node, &kept, index, goal)?;
            for (start, length) in freed {
                self.release(tx, start, length)?;
            }
        }
        node.set_size(len);
        self.finish_node(tx, node, &before)
    }
}
