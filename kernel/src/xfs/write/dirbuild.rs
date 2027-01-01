//! A directory laid out from its entries, in the smallest of the formats that holds them: short form inside the inode,
//! one block, data blocks with one leaf block, or data blocks with several leaf blocks under a node, and free index
//! blocks. Block numbers, checksums and the position on disk are filled in when the blocks are placed.

use super::{put16, put32, put64};
use crate::block::Result;
use crate::fs::push_entry;
use alloc::vec::Vec;

/// An empty list with room for `count`: a folder's lists are as long as the disk says.
fn room<T>(count: usize) -> Result<Vec<T>> {
    let mut out = Vec::new();
    out.try_reserve_exact(count).map_err(|_| "out of memory")?;
    Ok(out)
}

/// File positions (bytes) of the leaf blocks and of the free index blocks.
pub const LEAF_OFFSET: u64 = 1 << 35;
pub const FREE_OFFSET: u64 = 2 << 35;
const DATA_HEADER: usize = 64;
const LEAF_HEADER: usize = 64;

#[derive(Clone)]
pub struct Entry {
    pub name: Vec<u8>,
    pub inode: u64,
    pub ftype: u8,
}

/// One directory block of the image: its first file block, the content and where its checksum goes.
pub struct DirBlock {
    pub offset: u64,
    pub data: Vec<u8>,
    pub crc_at: usize,
    /// Byte position of the field that holds the disk address.
    pub address_at: usize,
}

pub enum Image {
    Short(Vec<u8>),
    Blocks { blocks: Vec<DirBlock>, size: u64 },
}

pub struct Layout<'a> {
    /// Bytes of a directory block.
    pub block: usize,
    /// Bytes of a filesystem block: file positions of blocks count in these.
    pub fsblock: usize,
    /// Room in the data fork of the inode.
    pub fork: usize,
    pub uuid: &'a [u8; 16],
    pub inode: u64,
    pub parent: u64,
}

/// The hash of a name as directory leaves sort by it.
pub fn hash(name: &[u8]) -> u32 {
    let mut hash = 0u32;
    let mut rest = name;
    while rest.len() >= 4 {
        hash = (rest[0] as u32) << 21
            ^ (rest[1] as u32) << 14
            ^ (rest[2] as u32) << 7
            ^ rest[3] as u32
            ^ hash.rotate_left(28);
        rest = &rest[4..];
    }
    match rest {
        &[a, b, c] => (a as u32) << 14 ^ (b as u32) << 7 ^ c as u32 ^ hash.rotate_left(21),
        &[a, b] => (a as u32) << 7 ^ b as u32 ^ hash.rotate_left(14),
        &[a] => a as u32 ^ hash.rotate_left(7),
        _ => hash,
    }
}

/// Room a name takes in a data block.
fn entry_size(name: usize) -> usize {
    (8 + 1 + name + 1 + 2).next_multiple_of(8)
}

/// The short form, if it fits in the inode (and the block form would fit a block, as Linux requires).
fn short(layout: &Layout, entries: &[Entry]) -> Option<Vec<u8>> {
    let big = entries.iter().map(|e| e.inode).chain([layout.parent]).filter(|&n| n > u32::MAX as u64).count();
    if entries.len() > 255 {
        return None;
    }
    let number = |out: &mut Vec<u8>, n: u64| {
        if big > 0 {
            out.extend_from_slice(&n.to_be_bytes());
        } else {
            out.extend_from_slice(&(n as u32).to_be_bytes());
        }
    };
    let mut out = alloc::vec![entries.len() as u8, big as u8];
    number(&mut out, layout.parent);
    // the positions the names would have in a data block, after "." and ".."
    let mut offset = DATA_HEADER + 2 * entry_size(2);
    for e in entries {
        out.push(e.name.len() as u8);
        out.extend_from_slice(&(offset as u16).to_be_bytes());
        out.extend_from_slice(&e.name);
        out.push(e.ftype);
        number(&mut out, e.inode);
        offset += entry_size(e.name.len());
    }
    (out.len() <= layout.fork && offset + (entries.len() + 2) * 8 + 8 <= layout.block).then_some(out)
}

/// The start of a data block: magic, checksum, address, log position, owner.
fn data_block(layout: &Layout, magic: &[u8; 4]) -> Result<Vec<u8>> {
    let mut data = crate::mem::file_buffer(layout.block)?;
    data[..4].copy_from_slice(magic);
    data[24..40].copy_from_slice(layout.uuid);
    put64(&mut data, 40, layout.inode);
    Ok(data)
}

fn write_entry(data: &mut [u8], at: usize, e: &Entry) -> usize {
    let size = entry_size(e.name.len());
    put64(data, at, e.inode);
    data[at + 8] = e.name.len() as u8;
    data[at + 9..at + 9 + e.name.len()].copy_from_slice(&e.name);
    data[at + 9 + e.name.len()] = e.ftype;
    put16(data, at + size - 2, at as u16);
    size
}

/// Marks `from..to` unused and notes it as the largest free space.
fn unused(data: &mut [u8], from: usize, to: usize) {
    if to > from {
        put16(data, from, 0xFFFF);
        put16(data, from + 2, (to - from) as u16);
        put16(data, to - 2, from as u16);
        put16(data, DATA_HEADER - 16, from as u16);
        put16(data, DATA_HEADER - 14, (to - from) as u16);
    }
}

/// (hash, address) of every name, sorted, as leaf entries are.
type Hashes = Vec<(u32, u32)>;

fn put_hashes(data: &mut [u8], at: usize, hashes: &[(u32, u32)]) {
    for (i, &(hash, value)) in hashes.iter().enumerate() {
        put32(data, at + i * 8, hash);
        put32(data, at + i * 8 + 4, value);
    }
}

impl Layout<'_> {
    /// Filesystem blocks of one directory block.
    fn per_block(&self) -> u64 {
        (self.block / self.fsblock) as u64
    }
}

fn single_block(layout: &Layout, all: &[&Entry]) -> Result<Option<DirBlock>> {
    let names: usize = all.iter().map(|e| entry_size(e.name.len())).sum();
    let tail = all.len() * 8 + 8;
    if DATA_HEADER + names + tail > layout.block {
        return Ok(None);
    }
    let mut data = data_block(layout, b"XDB3")?;
    let mut at = DATA_HEADER;
    let mut hashes: Hashes = room(all.len())?;
    for e in all {
        hashes.push((hash(&e.name), (at / 8) as u32));
        at += write_entry(&mut data, at, e);
    }
    hashes.sort_unstable();
    let leaf = layout.block - tail;
    unused(&mut data, at, leaf);
    put_hashes(&mut data, leaf, &hashes);
    put32(&mut data, layout.block - 8, all.len() as u32);
    Ok(Some(DirBlock { offset: 0, data, crc_at: 4, address_at: 8 }))
}

/// The data blocks, with the largest free space of each and the leaf entries of all names.
fn data_blocks(layout: &Layout, all: &[&Entry]) -> Result<(Vec<DirBlock>, Vec<u16>, Hashes)> {
    let (mut blocks, mut best, mut hashes) = (Vec::new(), Vec::new(), room(all.len())?);
    let mut next = 0;
    while next < all.len() {
        let index = blocks.len();
        let mut data = data_block(layout, b"XDD3")?;
        let mut at = DATA_HEADER;
        while next < all.len() && at + entry_size(all[next].name.len()) <= layout.block {
            hashes.push((hash(&all[next].name), ((index * layout.block + at) / 8) as u32));
            at += write_entry(&mut data, at, all[next]);
            next += 1;
        }
        unused(&mut data, at, layout.block);
        push_entry(&mut best, (layout.block - at) as u16)?;
        let offset = index as u64 * layout.per_block();
        push_entry(&mut blocks, DirBlock { offset, data, crc_at: 4, address_at: 8 })?;
    }
    hashes.sort_unstable();
    Ok((blocks, best, hashes))
}

/// The header of a leaf or node block of the hash tree.
fn hash_block(layout: &Layout, magic: u16, count: usize, offset: u64) -> Result<DirBlock> {
    let mut data = crate::mem::file_buffer(layout.block)?;
    put16(&mut data, 8, magic);
    data[32..48].copy_from_slice(layout.uuid);
    put64(&mut data, 48, layout.inode);
    put16(&mut data, 56, count as u16);
    Ok(DirBlock { offset, data, crc_at: 12, address_at: 16 })
}

fn leaf_blocks(layout: &Layout, hashes: &[(u32, u32)], best: &[u16]) -> Result<Vec<DirBlock>> {
    let (first, step) = (LEAF_OFFSET / layout.fsblock as u64, layout.per_block());
    let mut out = Vec::new();
    // one leaf block with the free index at its end
    if LEAF_HEADER + hashes.len() * 8 + best.len() * 2 + 4 <= layout.block {
        let mut leaf = hash_block(layout, 0x3DF1, hashes.len(), first)?;
        put_hashes(&mut leaf.data, LEAF_HEADER, hashes);
        let tail = layout.block - 4;
        for (i, &free) in best.iter().enumerate() {
            put16(&mut leaf.data, tail - (best.len() - i) * 2, free);
        }
        put32(&mut leaf.data, tail, best.len() as u32);
        push_entry(&mut out, leaf)?;
        return Ok(out);
    }
    let room = (layout.block - LEAF_HEADER) / 8;
    let count = hashes.len().div_ceil(room);
    if count > room {
        return Err("XFS: the folder has too many entries for DerpOS");
    }
    // with several leaves, a node in front of them leads to each by its highest hash
    let base = first + if count > 1 { step } else { 0 };
    let mut node = hash_block(layout, 0x3EBE, count, first)?;
    put16(&mut node.data, 58, 1);
    let (mut next, mut leaves) = (0, Vec::new());
    for i in 0..count {
        let take = hashes.len() / count + usize::from(i < hashes.len() % count);
        let mut leaf = hash_block(layout, 0x3DFF, take, base + i as u64 * step)?;
        put_hashes(&mut leaf.data, LEAF_HEADER, &hashes[next..next + take]);
        if i + 1 < count {
            put32(&mut leaf.data, 0, (base + (i as u64 + 1) * step) as u32);
        }
        if i > 0 {
            put32(&mut leaf.data, 4, (base + (i as u64 - 1) * step) as u32);
        }
        next += take;
        put32(&mut node.data, LEAF_HEADER + i * 8, hashes[next - 1].0);
        put32(&mut node.data, LEAF_HEADER + i * 8 + 4, (base + i as u64 * step) as u32);
        push_entry(&mut leaves, leaf)?;
    }
    if count > 1 {
        push_entry(&mut out, node)?;
    }
    out.try_reserve(leaves.len()).map_err(|_| "out of memory")?;
    out.append(&mut leaves);
    // the free index moves to blocks of its own
    let per_block = (layout.block - DATA_HEADER) / 2;
    for (i, part) in best.chunks(per_block).enumerate() {
        let mut data = data_block(layout, b"XDF3")?;
        put32(&mut data, 48, (i * per_block) as u32);
        put32(&mut data, 52, part.len() as u32);
        put32(&mut data, 56, part.len() as u32);
        for (j, &free) in part.iter().enumerate() {
            put16(&mut data, DATA_HEADER + j * 2, free);
        }
        let offset = FREE_OFFSET / layout.fsblock as u64 + i as u64 * step;
        push_entry(&mut out, DirBlock { offset, data, crc_at: 4, address_at: 8 })?;
    }
    Ok(out)
}

pub fn build(layout: &Layout, entries: &[Entry]) -> Result<Image> {
    if let Some(data) = short(layout, entries) {
        return Ok(Image::Short(data));
    }
    let dot = |name: &[u8], inode| Entry { name: name.to_vec(), inode, ftype: 2 };
    let dots = [dot(b".", layout.inode), dot(b"..", layout.parent)];
    let mut all: Vec<&Entry> = room(entries.len() + 2)?;
    all.extend(dots.iter().chain(entries));
    if let Some(block) = single_block(layout, &all)? {
        return Ok(Image::Blocks { size: layout.block as u64, blocks: alloc::vec![block] });
    }
    let (mut blocks, best, hashes) = data_blocks(layout, &all)?;
    let size = blocks.len() as u64 * layout.block as u64;
    let mut tail = leaf_blocks(layout, &hashes, &best)?;
    blocks.try_reserve(tail.len()).map_err(|_| "out of memory")?;
    blocks.append(&mut tail);
    Ok(Image::Blocks { blocks, size })
}

/// The name hash and the formats a folder goes through as it grows.
pub fn selftest() -> bool {
    let formats = |fsblock: usize, count: u32| {
        let layout = Layout { block: 4096, fsblock, fork: 336, uuid: &[7; 16], inode: 131, parent: 128 };
        let entries: Vec<Entry> = (0..count)
            .map(|i| Entry { name: alloc::format!("name{i:05}").into_bytes(), inode: 200 + i as u64, ftype: 1 })
            .collect();
        match build(&layout, &entries) {
            Ok(Image::Short(_)) => Some((0, 0, 0)),
            Ok(Image::Blocks { blocks, size }) => {
                // every directory block starts a whole number of directory blocks into the file
                if blocks.iter().any(|b| b.offset % layout.per_block() != 0) {
                    return None;
                }
                let at = |from: u64| blocks.iter().filter(|b| b.offset >= from / fsblock as u64).count();
                Some((size / 4096, at(LEAF_OFFSET) - at(FREE_OFFSET), at(FREE_OFFSET)))
            }
            Err(_) => None,
        }
    };
    hash(b".") == 0x2e
        && hash(b"..") == 0x172e
        && [1024, 4096].into_iter().all(|bs| {
            formats(bs, 3) == Some((0, 0, 0))
                && formats(bs, 50) == Some((1, 0, 0))
                && formats(bs, 300) == Some((2, 1, 0))
                && matches!(formats(bs, 2000), Some((_, 5, 1)))
        })
}
