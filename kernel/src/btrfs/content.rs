//! Changing the content of a file. The part of the file that changes is written anew as a whole (copy on write):
//! the extents that overlap it are dropped, new ones are written to free space.

use super::txn::{insert, remove};
use super::write::NODATASUM;
use super::*;

const INLINE_LIMIT: u64 = 2048;
/// The largest extent written: its checksums still fit into one small item.
const PIECE: u64 = 1 << 20;
const XATTR_ITEM: u8 = 24;
const CAPABILITY: &[u8] = b"security.capability";

/// A file extent item as far as changes need it.
struct Span {
    key: Key,
    data: Vec<u8>,
    /// File bytes covered.
    start: u64,
    end: u64,
    inline: bool,
    /// A hole or a preallocated extent: reads as zeros, so it is cut, never written out.
    zero: bool,
}

/// What a change does to the inode's count of bytes used.
#[derive(Default)]
struct Usage {
    added: u64,
    removed: u64,
}

impl Btrfs {
    /// The extent items that reach into `from..to`. A change looks only at these: a file may have more of them
    /// elsewhere than one search takes.
    fn spans(&mut self, node: Node, from: u64, to: u64) -> Result<Vec<Span>> {
        let tree = self.tree(node.tree)?;
        let key = |offset| Key::new(node.ino, EXTENT_DATA, offset);
        // the extent that starts at or before `from` may reach into the range
        let before = self.last_before(tree, key(from.saturating_add(1)))?;
        let first = before.filter(|k| k.object == node.ino && k.kind == EXTENT_DATA).map_or(from, |k| k.offset);
        let items = self.search(tree, key(first), key(to.saturating_sub(1)))?;
        let mut spans: Vec<Span> = Vec::new();
        for (key, data) in items {
            // no encryption and no other encoding
            if data.len() < 21 || data[17..20] != [0; 3] {
                return Err("btrfs: the file has a kind of extent that cannot be changed");
            }
            let (inline, length) = match data[20] {
                0 => (true, le64(&data, 8)?),
                1 | 2 if data.len() >= 53 => (false, le64(&data, 45)?),
                _ => return Err(BAD),
            };
            let end = key.offset.checked_add(length).ok_or(BAD)?;
            if inline && key.offset != 0 || spans.last().is_some_and(|s| s.end > key.offset) {
                return Err(BAD);
            }
            let zero = !inline && (data[20] == 2 || le64(&data, 21)? == 0);
            spans.push(Span { start: key.offset, end, inline, zero, key, data });
        }
        Ok(spans)
    }

    /// Removes one extent item and lets go of its data. Returns the bytes the file used for it.
    pub(super) fn remove_extent(&mut self, node: Node, key: Key, data: &[u8]) -> Result<u64> {
        self.modify(node.tree, key, |items| remove(items, key).map(|_| ()))?;
        if *data.get(20).ok_or(BAD)? == 0 {
            return le64(data, 8);
        }
        let (disk, disk_length, skip, length) = (le64(data, 21)?, le64(data, 29)?, le64(data, 37)?, le64(data, 45)?);
        if disk == 0 {
            return Ok(0); // a hole
        }
        self.drop_data_ref(disk, disk_length, node, key.offset.wrapping_sub(skip))?;
        Ok(length)
    }

    fn put_item(&mut self, node: Node, key: Key, data: Vec<u8>) -> Result<()> {
        self.modify(node.tree, key, |items| insert(items, key, data))
    }

    fn put_hole(&mut self, node: Node, from: u64, to: u64) -> Result<()> {
        // with "no holes" a gap needs no record
        if from >= to || le64(&self.txn.superblock, 0xBC)? & 0x200 != 0 {
            return Ok(());
        }
        let mut data = alloc::vec![0u8; 53];
        data[0..8].copy_from_slice(&self.txn.generation.to_le_bytes());
        data[8..16].copy_from_slice(&(to - from).to_le_bytes());
        data[20] = 1;
        data[45..53].copy_from_slice(&(to - from).to_le_bytes());
        self.put_item(node, Key::new(node.ino, EXTENT_DATA, from), data)
    }

    /// Cuts `write` (and everything from `end` on, when the file shrinks) out of a hole or preallocated extent.
    /// The parts left over stay as they are: both of them refer to the same preallocated data.
    fn cut_zeros(
        &mut self,
        node: Node,
        span: &Span,
        write: Option<(u64, u64)>,
        end: Option<u64>,
        usage: &mut Usage,
    ) -> Result<()> {
        let write = write.filter(|&(low, high)| span.start < high && span.end > low);
        let head_end = write.map_or(u64::MAX, |w| w.0).min(end.unwrap_or(u64::MAX)).min(span.end);
        let head = (span.start < head_end).then_some((span.start, head_end));
        let tail = write.filter(|w| end.is_none() && w.1 < span.end).map(|w| (w.1.max(span.start), span.end));
        let (disk, disk_length, skip) = (le64(&span.data, 21)?, le64(&span.data, 29)?, le64(&span.data, 37)?);
        self.modify(node.tree, span.key, |items| remove(items, span.key).map(|_| ()))?;
        if disk != 0 {
            usage.removed += span.end - span.start;
            let reference = span.start.wrapping_sub(skip);
            match (head, tail) {
                (None, None) => self.drop_data_ref(disk, disk_length, node, reference)?,
                (Some(_), Some(_)) => self.add_data_ref(disk, disk_length, node, reference)?,
                _ => {}
            }
        }
        for (from, to) in head.into_iter().chain(tail) {
            let mut data = span.data.clone();
            if disk != 0 {
                let skip = skip.checked_add(from - span.start).ok_or(BAD)?;
                data[37..45].copy_from_slice(&skip.to_le_bytes());
                usage.added += to - from;
            } else {
                data[8..16].copy_from_slice(&(to - from).to_le_bytes());
                data[37..45].fill(0);
            }
            data[45..53].copy_from_slice(&(to - from).to_le_bytes());
            self.put_item(node, Key::new(node.ino, EXTENT_DATA, from), data)?;
        }
        Ok(())
    }

    /// Records a hole wherever `from..to` has no extent item (volumes without "no holes").
    fn fill_gaps(&mut self, node: Node, from: u64, to: u64) -> Result<()> {
        let mut at = from;
        for s in self.spans(node, from, to)? {
            if s.end <= at || s.start >= to {
                continue;
            }
            self.put_hole(node, at, s.start)?;
            at = s.end;
        }
        self.put_hole(node, at, to)
    }

    /// Writes `from..to` (whole sectors) as new extents: the old content up to `keep`, `patch` over it, zeros else.
    #[allow(clippy::too_many_arguments)]
    fn put_data(
        &mut self,
        node: Node,
        old: &mut extents::Layout,
        keep: u64,
        patch: (u64, &[u8]),
        from: u64,
        to: u64,
        sums: bool,
    ) -> Result<u64> {
        let mut at = from;
        while at < to {
            let (bytenr, length) = self.allocate((to - at).min(PIECE))?;
            let mut buffer = Vec::new();
            buffer.try_reserve_exact(length as usize).map_err(|_| "out of memory")?;
            buffer.resize(length as usize, 0u8);
            if at < keep {
                let n = (keep - at).min(length) as usize;
                self.fill(old, at, &mut buffer[..n])?;
            }
            let (start, data) = patch;
            let (low, high) = (at.max(start), (at + length).min(start + data.len() as u64));
            if low < high {
                let source = &data[(low - start) as usize..(high - start) as usize];
                buffer[(low - at) as usize..(high - at) as usize].copy_from_slice(source);
            }
            self.write_logical(bytenr, &buffer)?;
            self.new_data_extent(bytenr, length, node, at)?;
            if sums {
                self.add_sums(bytenr, &buffer)?;
            }
            let mut item = alloc::vec![0u8; 53];
            item[0..8].copy_from_slice(&self.txn.generation.to_le_bytes());
            item[8..16].copy_from_slice(&length.to_le_bytes());
            item[20] = 1;
            item[21..29].copy_from_slice(&bytenr.to_le_bytes());
            item[29..37].copy_from_slice(&length.to_le_bytes());
            item[45..53].copy_from_slice(&length.to_le_bytes());
            self.put_item(node, Key::new(node.ino, EXTENT_DATA, at), item)?;
            at += length;
        }
        Ok(to.saturating_sub(from))
    }

    /// Writes `patch` at `offset` of a regular file and makes it `size` bytes long.
    pub(super) fn change_content(&mut self, node: Node, offset: u64, patch: &[u8], size: u64) -> Result<()> {
        let inode = self.inode_item(node)?;
        let mode = le32(&inode, 52)?;
        if mode & 0xF000 != 0x8000 {
            return Err("not a regular file");
        }
        Self::unprotected(&inode)?;
        let sector = self.sector_size()?;
        // far below the point where offsets could overflow
        if size > 1 << 60 {
            return Err("file too large");
        }
        let old_size = le64(&inode, 16)?;
        // nothing to change: no new times, no rights taken away, no extent written again
        if patch.is_empty() && size == old_size {
            return Ok(());
        }
        // cutting a file frees room: a full volume must not refuse it
        if !patch.is_empty() || size > old_size {
            self.keep_reserve();
        }
        let sums = le64(&inode, 64)? & NODATASUM == 0;
        let end = offset.checked_add(patch.len() as u64).ok_or("file too large")?;
        let up = |v: u64| v.checked_next_multiple_of(sector).ok_or("damaged btrfs: a size");
        let down = |v: u64| v / sector * sector;
        let (old_end, new_end) = (up(old_size)?, up(size)?);
        let shrink = size < old_size;
        let keep = old_size.min(size);
        // the part of the file the change reaches; all of it when it becomes short enough to live in the inode
        let first = if patch.is_empty() { old_size.min(size) } else { offset.min(old_size).min(size) };
        let low = if size <= INLINE_LIMIT { 0 } else { down(first) };
        let high = if shrink || size <= INLINE_LIMIT { u64::MAX } else { up(end)?.max(low + sector) };
        let spans = self.spans(node, low, high)?;
        let mut old = self.layout(node, old_size, low, high.min(old_size))?;
        // (preallocated room past the end of a small file is not given up for inline data)
        let room = spans.iter().any(|s| !s.inline && s.end > new_end);
        let to_inline = size <= INLINE_LIMIT && size < sector && (shrink || !room);

        let mut usage = Usage::default();
        if to_inline {
            let mut whole = alloc::vec![0u8; size as usize];
            if keep > 0 {
                if sums {
                    for s in spans.iter().filter(|s| !s.inline && !s.zero && s.start < keep) {
                        self.verify_extent(&s.data)?;
                    }
                }
                self.fill(&mut old, 0, &mut whole[..keep as usize])?;
            }
            if offset < size {
                let n = patch.len().min((size - offset) as usize);
                whole[offset as usize..offset as usize + n].copy_from_slice(&patch[..n]);
            }
            for s in &spans {
                usage.removed += self.remove_extent(node, s.key, &s.data)?;
            }
            if size > 0 {
                let mut item = alloc::vec![0u8; 21];
                item[0..8].copy_from_slice(&self.txn.generation.to_le_bytes());
                item[8..16].copy_from_slice(&size.to_le_bytes());
                item.extend_from_slice(&whole);
                self.put_item(node, Key::new(node.ino, EXTENT_DATA, 0), item)?;
                usage.added += size;
            }
        } else {
            // the range written anew: the sectors of the patch, or the one a shorter file ends in; and the whole
            // of every extent with data that reaches into it
            let data = |s: &Span| !s.inline && !s.zero;
            let mut write = if !patch.is_empty() {
                Some((down(offset), up(end)?))
            } else if shrink && spans.iter().any(|s| data(s) && s.start < new_end && s.end > down(size)) {
                Some((down(size), new_end))
            } else {
                None
            };
            if let Some((low, high)) = &mut write {
                for s in spans.iter().filter(|s| data(s)) {
                    if s.start < *high && s.end > *low {
                        *low = s.start.min(*low);
                        *high = s.end.max(*high);
                    }
                }
            }
            // inline data moves into an extent of its own, together with the patch if they meet
            let inline = spans.first().is_some_and(|s| s.inline);
            let mut segments = [write, None];
            if inline {
                let head = old_end.min(new_end);
                segments = match write {
                    Some((low, high)) if low <= head => [Some((0, high.max(head))), None],
                    _ => [Some((0, head)), write],
                };
            }
            if sums {
                for s in spans.iter().filter(|s| data(s)) {
                    let touched = segments.iter().flatten().any(|&(l, h)| s.start < h.min(keep) && s.end > l);
                    let replaced = offset <= s.start && end >= s.end.min(keep);
                    if touched && !replaced {
                        self.verify_extent(&s.data)?;
                    }
                }
            }
            for s in &spans {
                let written = write.is_some_and(|(low, high)| s.start < high && s.end > low);
                if !(s.inline || written || shrink && s.end > new_end) {
                    continue;
                }
                if s.zero {
                    self.cut_zeros(node, s, write, shrink.then_some(new_end), &mut usage)?;
                } else {
                    usage.removed += self.remove_extent(node, s.key, &s.data)?;
                }
            }
            for (from, to) in segments.into_iter().flatten() {
                usage.added += self.put_data(node, &mut old, keep, (offset, patch), from, to.min(new_end), sums)?;
            }
            self.fill_gaps(node, old_end, new_end)?;
        }
        self.drop_capability(node)?;
        self.update_inode(node, true, |inode| {
            let used = le64(inode, 24)?.checked_sub(usage.removed).and_then(|u| u.checked_add(usage.added));
            inode[16..24].copy_from_slice(&size.to_le_bytes());
            inode[24..32].copy_from_slice(&used.ok_or(BAD)?.to_le_bytes());
            // as Linux does on a write: the file loses the right to run as its owner or group
            let group = if mode & 0o010 != 0 { 0o2000 } else { 0 };
            inode[52..56].copy_from_slice(&(mode & !(0o4000 | group)).to_le_bytes());
            Ok(())
        })
    }

    /// Linux takes the file capabilities from a file that is written.
    fn drop_capability(&mut self, node: Node) -> Result<()> {
        let tree = self.tree(node.tree)?;
        let hash = crate::crc32c::update(0xFFFF_FFFE, CAPABILITY) as u64;
        let key = Key::new(node.ino, XATTR_ITEM, hash);
        let Some((_, data)) = self.search(tree, key, key)?.pop() else { return Ok(()) };
        let length = 30 + le16(&data, 25)? as usize + le16(&data, 27)? as usize;
        if data.get(30..30 + CAPABILITY.len()) != Some(CAPABILITY) || length != data.len() {
            return Err("btrfs: the file has capabilities that cannot be removed");
        }
        self.modify(node.tree, key, |items| remove(items, key).map(|_| ()))
    }
}
