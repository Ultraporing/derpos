//! Removing entries and keeping the tree in shape: splits, merges and the free blocks.

use super::*;

impl Tree<'_> {
    /// A block of the allocation that is free on the disk: not one this plan freed, which the disk still points to.
    fn spare_block(&mut self) -> Option<u64> {
        let s = &mut self.space;
        let free = |i: &u64| s.used.get(*i as usize / 8).is_some_and(|b| b >> (i % 8) & 1 == 0);
        let i = (0..s.blocks).find(|i| free(i) && !s.freed.contains(i))?;
        s.used[i as usize / 8] |= 1 << (i % 8);
        s.dirty = true;
        Some(i)
    }

    /// A free block of the index allocation, which grows if there is none.
    fn take_block(&mut self) -> Result<u64> {
        if !self.space.resident {
            return Err("NTFS: this directory's index bitmap is not resident, the index cannot grow");
        }
        if let Some(i) = self.spare_block() {
            return Ok(i);
        }
        let s = &mut self.space;
        let number = s.blocks;
        // the allocation is in whole clusters and may have room for the block already
        let have: u64 = s.runs.iter().map(|r| r.len).sum();
        let need = ((number + 1) * s.block_size).div_ceil(self.fs.cluster).saturating_sub(have);
        if need > 0 {
            let near = s.runs.last().map_or(0, |r| r.lcn + r.len);
            let (pieces, update) = self.fs.allocate_avoiding(need, near, &s.avoid)?;
            s.updates.push(update);
            let mut vcn = have;
            for (lcn, len) in pieces {
                s.avoid.push((lcn, len));
                match s.runs.last_mut() {
                    Some(r) if r.lcn != SPARSE && r.lcn + r.len == lcn => r.len += len,
                    _ => s.runs.push(Run { vcn, len, lcn }),
                }
                vcn += len;
            }
        }
        s.blocks += 1;
        s.extended = true;
        s.dirty = true;
        while number as usize / 8 >= s.used.len() {
            s.used.extend_from_slice(&[0; 8]);
        }
        s.used[number as usize / 8] |= 1 << (number % 8);
        Ok(number)
    }

    /// Where `node`, which gains entries of a neighbour, is written: a block nothing on disk points to, so that the
    /// one write of the parent switches over. With no such block it stays and is written before its parent, unless
    /// its own entry moved further up (that write would have to come first and last), then the index grows.
    fn place_gainer(&mut self, node: &mut Level) -> Result<()> {
        let number = node.block.ok_or(BAD)?;
        let fresh = match self.spare_block() {
            Some(n) => n,
            None if self.gave != Some(number) => {
                self.gainers.push(number);
                return Ok(());
            }
            None => self.take_block()?,
        };
        self.free_block(number)?;
        node.node.buffer = Vec::new();
        node.block = Some(fresh);
        Ok(())
    }

    fn free_block(&mut self, number: u64) -> Result<()> {
        *self.space.used.get_mut(number as usize / 8).ok_or(BAD)? &= !(1 << (number % 8));
        self.space.dirty = true;
        self.space.freed.push(number);
        self.blocks.remove(&number);
        Ok(())
    }

    /// The way to the entry of file `number` called `name`, appended to `path`. Names that differ only in case sort
    /// as equal, so both sides of an equal key are looked at.
    fn find(&self, path: &mut Vec<Level>, name: &[u16], number: u64, visits: &mut u32) -> Result<bool> {
        let k = path.len() - 1;
        for i in 0..path[k].node.entries.len() {
            path[k].at = i;
            let e = &path[k].node.entries[i];
            let end = e[12] & 2 != 0;
            let order = if end { Ordering::Less } else { collate(name, &entry_name(e)?, self.upcase) };
            if order == Ordering::Greater {
                continue;
            }
            let found = !end && order == Ordering::Equal && le(e, 0, 8)? & REF_MASK == number && entry_name(e)? == name;
            if found {
                return Ok(true);
            }
            if self.descend(path)? {
                *visits = visits.checked_sub(1).ok_or(BAD)?;
                if self.find(path, name, number, visits)? {
                    return Ok(true);
                }
                path.pop();
            }
            if order == Ordering::Less {
                break;
            }
        }
        Ok(false)
    }

    /// Plans the removal of the entry of file `number` called `name`.
    pub(in super::super) fn remove(&mut self, name: &[u16], number: u64) -> Result<()> {
        let mut path = alloc::vec![self.root_level()];
        let mut visits = self.space.blocks as u32 * 2 + 16;
        if !self.find(&mut path, name, number, &mut visits)? {
            return Err(BAD);
        }
        let k = path.len() - 1;
        let at = path[k].at;
        let child = child_of(&path[k].node.entries[at]);
        path[k].changed = true;
        if child.is_none() {
            path[k].node.entries.remove(at);
        } else {
            // an inner entry: the largest one below it takes its place
            self.descend(&mut path)?;
            loop {
                let level = path.last_mut().ok_or(BAD)?;
                level.at = level.node.entries.len() - 1;
                if !self.descend(&mut path)? {
                    break;
                }
            }
            let leaf = path.last_mut().ok_or(BAD)?;
            let last = leaf.node.entries.len().checked_sub(2).ok_or(BAD)?;
            let moved = leaf.node.entries.remove(last);
            leaf.changed = true;
            self.gave = leaf.block;
            path[k].node.entries[at] = repointed(&moved, child);
        }
        self.rebalance(path)
    }

    fn store(&mut self, level: Level) -> Result<()> {
        let number = level.block.ok_or(BAD)?;
        self.blocks.insert(number, level.node);
        Ok(())
    }

    /// Splits full nodes and merges empty ones, from the leaf of `path` up to the root.
    pub(super) fn rebalance(&mut self, mut path: Vec<Level>) -> Result<()> {
        while path.len() > 1 {
            let level = path.pop().ok_or(BAD)?;
            if total(&level.node.entries) > self.capacity() {
                self.split(level, path.last_mut().ok_or(BAD)?)?;
            } else if level.node.entries.len() == 1 {
                self.merge(level, path.last_mut().ok_or(BAD)?)?;
            } else if level.changed {
                self.store(level)?;
            }
        }
        let root = path.pop().ok_or(BAD)?;
        if !root.changed {
            return Ok(());
        }
        self.root_changed = true;
        self.root = root.node.entries;
        if total(&self.root) > self.root_capacity {
            // the root moves down into a block of its own
            let number = self.take_block()?;
            let entries = core::mem::replace(&mut self.root, alloc::vec![end_entry(Some(self.space.vcn(number)))]);
            self.blocks.insert(number, Node { buffer: Vec::new(), entries, depth: 1 });
            return Ok(());
        }
        // a root that only points down takes the entries back, if they fit
        for _ in 0..MAX_DEPTH {
            let Some(vcn) = child_of(&self.root[0]).filter(|_| self.root.len() == 1) else { break };
            let (number, child) = self.load(vcn, 1)?;
            if total(&child.entries) > self.root_capacity {
                break;
            }
            self.root = child.entries;
            self.free_block(number)?;
        }
        Ok(())
    }

    /// The lower half stays, the middle entry moves up into `parent`, the upper half is a new block.
    fn split(&mut self, mut level: Level, parent: &mut Level) -> Result<()> {
        let entries = &mut level.node.entries;
        let n = entries.len();
        if n < 3 {
            return Err(BAD);
        }
        let (mut sum, mut middle) = (0, 1);
        let half = total(entries) / 2;
        for (i, e) in entries.iter().enumerate() {
            sum += e.len();
            if sum >= half {
                middle = i;
                break;
            }
        }
        let middle = middle.clamp(1, n - 2);
        let upper = entries.split_off(middle + 1);
        let mid = entries.pop().ok_or(BAD)?;
        entries.push(end_entry(child_of(&mid)));
        let number = self.take_block()?;
        let depth = level.node.depth;
        self.blocks.insert(number, Node { buffer: Vec::new(), entries: upper, depth });
        let own = self.space.vcn(level.block.ok_or(BAD)?);
        let at = parent.at;
        parent.node.entries[at] = with_child(&parent.node.entries[at], self.space.vcn(number));
        parent.node.entries.insert(at, with_child(&mid, own));
        parent.changed = true;
        self.store(level)
    }

    /// `level` has no keys left: with its neighbour and the parent's key between them it becomes one block, or two
    /// halves if they do not fit one.
    fn merge(&mut self, level: Level, parent: &mut Level) -> Result<()> {
        let at = parent.at;
        parent.changed = true;
        let number = level.block.ok_or(BAD)?;
        if parent.node.entries.len() == 1 {
            // only the root can point to a single child: what is left of that moves up
            if parent.block.is_some() {
                return Err("NTFS: unusual directory index (empty node)");
            }
            parent.node.entries[0] = end_entry(child_of(&level.node.entries[0]));
            return self.free_block(number);
        }
        // `separator` is the parent's entry between the two
        let separator = if at > 0 { at - 1 } else { 0 };
        let other = if at > 0 { at - 1 } else { 1 };
        let vcn = child_of(&parent.node.entries[other]).ok_or(BAD)?;
        let (sibling, node) = self.load(vcn, level.node.depth)?;
        if sibling == number || Some(sibling) == parent.block {
            return Err(BAD);
        }
        let neighbour = Level { block: Some(sibling), node, at: 0, changed: true };
        let (mut left, mut right) = if at > 0 { (neighbour, level) } else { (level, neighbour) };
        let end = left.node.entries.pop().ok_or(BAD)?;
        let inner = child_of(&end);
        if right.node.entries.iter().any(|e| child_of(e).is_some() != inner.is_some()) {
            return Err(BAD);
        }
        let mut all = core::mem::take(&mut left.node.entries);
        all.push(repointed(&parent.node.entries[separator], inner));
        all.append(&mut right.node.entries);
        let left_number = left.block.ok_or(BAD)?;
        if total(&all) <= self.capacity() {
            // all into the block which the pointer after the separator leads to
            right.node.entries = all;
            self.place_gainer(&mut right)?;
            parent.node.entries.remove(separator);
            let to = self.space.vcn(right.block.ok_or(BAD)?);
            parent.node.entries[separator] = with_child(&parent.node.entries[separator], to);
            self.free_block(left_number)?;
            return self.store(right);
        }
        let (mut sum, mut middle) = (0, 1);
        let half = total(&all) / 2;
        for (i, e) in all.iter().enumerate() {
            sum += e.len();
            if sum >= half {
                middle = i;
                break;
            }
        }
        if all.len() < 3 {
            return Err(BAD);
        }
        let middle = middle.clamp(1, all.len() - 2);
        right.node.entries = all.split_off(middle + 1);
        let mid = all.pop().ok_or(BAD)?;
        all.push(end_entry(child_of(&mid)));
        left.node.entries = all;
        // the one that had no keys gains the other's
        self.place_gainer(if at > 0 { &mut right } else { &mut left })?;
        parent.node.entries[separator] = with_child(&mid, self.space.vcn(left.block.ok_or(BAD)?));
        let to = self.space.vcn(right.block.ok_or(BAD)?);
        parent.node.entries[separator + 1] = with_child(&parent.node.entries[separator + 1], to);
        self.store(left)?;
        self.store(right)
    }
}
