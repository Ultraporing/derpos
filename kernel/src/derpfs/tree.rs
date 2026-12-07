//! Copy-on-write B+tree: lookups, inserts, deletes, splits and merges.

use super::*;

impl DerpFs {
    // ------------------------------------------------------------ tree: reading

    /// Descends to the leaf that would hold k. Also returns the smallest
    /// separator greater than k seen on the way: where the next leaf starts.
    pub(super) fn descend(&mut self, k: Key) -> Result<(usize, Option<Key>)> {
        let (mut block, mut generation) = (self.work.root, self.work.root_gen);
        let mut bound = None;
        let mut level = self.work.height - 1;
        loop {
            let slot = self.node_get(block, generation, level)?;
            if level == 0 {
                return Ok((slot, bound));
            }
            let n = self.node(slot);
            let i = ptr_find(n, k);
            if i + 1 < nitems(n) {
                bound = Some(rdkey(n, ptr_at(i + 1)));
            }
            (block, generation) = child_of(n, i);
            level -= 1;
        }
    }

    /// The first item with key >= k.
    pub(super) fn tree_next(&mut self, mut k: Key) -> Result<Option<Item>> {
        for _ in 0..1u32 << 24 {
            let (slot, bound) = self.descend(k)?;
            let n = self.node(slot);
            let (pos, idx, _) = leaf_find(n, k);
            if idx < nitems(n) {
                let len = rd16(n, pos + 16);
                let mut item = Item { key: rdkey(n, pos), len, value: [0; MAX_VALUE] };
                item.value[..len].copy_from_slice(&n[pos + 18..pos + 18 + len]);
                return Ok(Some(item));
            }
            match bound {
                Some(b) if b > k => k = b,
                _ => return Ok(None),
            }
        }
        Err("damaged DerpFS volume (tree loop)")
    }

    /// Exact lookup.
    pub(super) fn tree_get(&mut self, k: Key) -> Result<Option<Item>> {
        Ok(self.tree_next(k)?.filter(|i| i.key == k))
    }

    // ------------------------------------------------------------ tree: writing

    /// Makes the child `idx` of the (dirty) parent, or the root, writable by
    /// copying it.
    pub(super) fn cow(&mut self, parent: Option<usize>, idx: usize, level: usize) -> Result<usize> {
        let (block, generation) = match parent {
            Some(p) => child_of(self.node(p), idx),
            None => (self.work.root, self.work.root_gen),
        };
        if generation == self.txn {
            return self.node_get(block, generation, level);
        }
        let (c, copy) = self.node_new(level)?; // first: may evict clean nodes
        let n = self.node_get(block, generation, level)?;
        self.cache.copy_within(n * BS + 26..(n + 1) * BS, c * BS + 26); // nitems, records
        self.pend_free(block, 1)?;
        let txn = self.txn;
        match parent {
            Some(p) => {
                let n = self.node_mut(p);
                wr64(n, ptr_at(idx) + 16, copy);
                wr64(n, ptr_at(idx) + 24, txn);
            }
            None => {
                self.work.root = copy;
                self.work.root_gen = txn;
            }
        }
        Ok(c)
    }

    /// Copies the path from the root to the leaf for k. If `lower` is set, a
    /// key below a node's first separator lowers it, so that every separator
    /// stays <= the keys below it.
    pub(super) fn descend_cow(&mut self, k: Key, lower: bool) -> Result<TreePath> {
        let mut path = TreePath::default();
        let (mut parent, mut pidx) = (None, 0);
        let height = self.work.height;
        for d in 0..height {
            let level = height - 1 - d;
            let slot = self.cow(parent, pidx, level)?;
            path.node[d] = slot;
            if level == 0 {
                break;
            }
            let i = ptr_find(self.node(slot), k);
            if lower && i == 0 && k < rdkey(self.node(slot), ptr_at(0)) {
                wrkey(self.node_mut(slot), ptr_at(0), k);
            }
            path.idx[d] = i;
            parent = Some(slot);
            pidx = i;
        }
        Ok(path)
    }

    /// Inserts a child pointer at position `pos` of the node at depth
    /// `depth - 1`, splitting upwards. Depth 0 means: above the root.
    pub(super) fn insert_ptr(&mut self, path: &TreePath, depth: usize, pos: usize, k: Key, child: u64) -> Result<()> {
        let txn = self.txn;
        if depth == 0 {
            // new root above the old one
            if self.work.height >= MAX_HEIGHT {
                return Err("tree too deep");
            }
            let (r, block) = self.node_new(self.work.height)?;
            let (old, old_gen) = (self.work.root, self.work.root_gen);
            let n = self.node_mut(r);
            set_ptr(n, 0, (0, 0), old, old_gen);
            set_ptr(n, 1, k, child, txn);
            set_nitems(n, 2);
            self.work.root = block;
            self.work.root_gen = txn;
            self.work.height += 1;
            return Ok(());
        }
        let d = depth - 1;
        let slot = path.node[d];
        let count = nitems(self.node(slot));
        if pos > count || count > MAX_PTRS {
            return Err(BAD_POINTER);
        }
        if count < MAX_PTRS {
            let n = self.node_mut(slot);
            n.copy_within(ptr_at(pos)..ptr_at(count), ptr_at(pos + 1));
            set_ptr(n, pos, k, child, txn);
            set_nitems(n, count + 1);
            return Ok(());
        }
        let level = self.node(slot)[25] as usize;
        let (q, qblock) = self.node_new(level)?;
        let half = count / 2;
        self.cache.copy_within(slot * BS + ptr_at(half)..slot * BS + ptr_at(count), q * BS + ptr_at(0));
        set_nitems(self.node_mut(q), count - half);
        set_nitems(self.node_mut(slot), half);
        let (into, at) = if pos <= half { (slot, pos) } else { (q, pos - half) };
        let n = self.node_mut(into);
        let c = nitems(n);
        n.copy_within(ptr_at(at)..ptr_at(c), ptr_at(at + 1));
        set_ptr(n, at, k, child, txn);
        set_nitems(n, c + 1);
        let separator = rdkey(self.node(q), ptr_at(0));
        let next = if d > 0 { path.idx[d - 1] + 1 } else { 0 };
        self.insert_ptr(path, d, next, separator, qblock)
    }

    pub(super) fn split_leaf(&mut self, path: &TreePath, d: usize) -> Result<()> {
        let l = path.node[d];
        let n = self.node(l);
        let (count, end) = (nitems(n), leaf_end(n));
        if count < 2 {
            return Err("item too large");
        }
        let (mut pos, mut s) = (HDR, 0);
        while s + 1 < count && pos - HDR < (end - HDR) / 2 {
            pos += 18 + rd16(n, pos + 16);
            s += 1;
        }
        if s == 0 {
            pos += 18 + rd16(n, pos + 16);
            s = 1;
        }
        let (r, rblock) = self.node_new(0)?;
        self.cache.copy_within(l * BS + pos..l * BS + end, r * BS + HDR);
        set_nitems(self.node_mut(r), count - s);
        set_nitems(self.node_mut(l), s);
        self.node_mut(l)[pos..end].fill(0);
        let separator = rdkey(self.node(r), HDR);
        let next = if d > 0 { path.idx[d - 1] + 1 } else { 0 };
        self.insert_ptr(path, d, next, separator, rblock)
    }

    pub(super) fn tree_insert(&mut self, k: Key, value: &[u8]) -> Result<()> {
        let len = value.len();
        if len > MAX_VALUE {
            return Err("item too large");
        }
        for _ in 0..4 {
            let path = self.descend_cow(k, true)?;
            let d = self.work.height - 1;
            let n = self.node_mut(path.node[d]);
            let (pos, _, found) = leaf_find(n, k);
            if found {
                return Err("already exists");
            }
            let end = leaf_end(n);
            if end + 18 + len <= BS {
                n.copy_within(pos..end, pos + 18 + len);
                wrkey(n, pos, k);
                wr16(n, pos + 16, len as u16);
                n[pos + 18..pos + 18 + len].copy_from_slice(value);
                set_nitems(n, nitems(n) + 1);
                return Ok(());
            }
            self.split_leaf(&path, d)?;
        }
        Err("tree insert failed")
    }

    /// Removes pointer path.idx[d] from node d and frees its child; empty
    /// nodes go too.
    pub(super) fn remove_ptr(&mut self, path: &TreePath, mut d: usize) -> Result<()> {
        loop {
            let slot = path.node[d];
            let (i, count) = (path.idx[d], nitems(self.node(slot)));
            if i >= count || count > MAX_PTRS {
                return Err(BAD_POINTER);
            }
            let (child, generation) = child_of(self.node(slot), i);
            self.free_node(child, generation)?;
            let n = self.node_mut(slot);
            n.copy_within(ptr_at(i + 1)..ptr_at(count), ptr_at(i));
            n[ptr_at(count - 1)..ptr_at(count)].fill(0);
            set_nitems(n, count - 1);
            if count > 1 {
                return Ok(());
            }
            if d == 0 {
                // everything is gone: the root becomes an empty leaf
                n[25] = 0;
                self.work.height = 1;
                return Ok(());
            }
            d -= 1;
        }
    }

    /// Merges a small leaf with a neighbour when both fit into one block.
    pub(super) fn try_merge(&mut self, path: &mut TreePath, d: usize) -> Result<()> {
        let parent = path.node[d - 1];
        let (i, count) = (path.idx[d - 1], nitems(self.node(parent)));
        if count < 2 {
            return Ok(());
        }
        let a = if i + 1 < count { i } else { i - 1 };
        let b = a + 1;
        let other = if a == i { b } else { a };
        let (block, generation) = child_of(self.node(parent), other);
        let o = self.node_get(block, generation, 0)?;
        if leaf_end(self.node(o)) - HDR + leaf_end(self.node(path.node[d])) - HDR > BS - HDR {
            return Ok(());
        }
        let left = self.cow(Some(parent), a, 0)?; // the right one is only read, then freed
        let (block, generation) = child_of(self.node(parent), b);
        let right = self.node_get(block, generation, 0)?;
        let (lend, rend) = (leaf_end(self.node(left)), leaf_end(self.node(right)));
        if lend + (rend - HDR) > BS {
            return Err("damaged DerpFS volume (tree changed)");
        }
        let items = nitems(self.node(left)) + nitems(self.node(right));
        self.cache.copy_within(right * BS + HDR..right * BS + rend, left * BS + lend);
        set_nitems(self.node_mut(left), items);
        path.idx[d - 1] = b;
        self.remove_ptr(path, d - 1)
    }

    /// Replaces root nodes that have a single child by that child.
    pub(super) fn collapse_root(&mut self) -> Result<()> {
        while self.work.height > 1 {
            let r = self.node_get(self.work.root, self.work.root_gen, self.work.height - 1)?;
            if nitems(self.node(r)) != 1 {
                break;
            }
            let (child, generation) = child_of(self.node(r), 0);
            self.free_node(self.work.root, self.work.root_gen)?;
            self.work.root = child;
            self.work.root_gen = generation;
            self.work.height -= 1;
        }
        Ok(())
    }

    /// Ok(false) if there is no such item.
    pub(super) fn tree_delete(&mut self, k: Key) -> Result<bool> {
        if self.tree_get(k)?.is_none() {
            return Ok(false);
        }
        let mut path = self.descend_cow(k, false)?;
        let d = self.work.height - 1;
        let n = self.node_mut(path.node[d]);
        let end = leaf_end(n);
        let (pos, _, found) = leaf_find(n, k);
        if !found {
            return Err("damaged DerpFS volume (tree changed)");
        }
        let size = 18 + rd16(n, pos + 16);
        n.copy_within(pos + size..end, pos);
        n[end - size..end].fill(0);
        set_nitems(n, nitems(n) - 1);
        if d > 0 {
            let n = self.node(path.node[d]);
            if nitems(n) == 0 {
                self.remove_ptr(&path, d - 1)?;
            } else if leaf_end(n) - HDR < (BS - HDR) / 4 {
                self.try_merge(&mut path, d)?;
            }
        }
        self.collapse_root()?;
        Ok(true)
    }
}
