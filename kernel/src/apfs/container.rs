//! The container (Apple File System Reference, "Container", "Volume"): the newest checkpoint superblock, the
//! container's object map and the volume superblocks.

use super::btree::{Omap, Tree};
use super::format::{self, BAD, Header, le32, le64};
use crate::block::Result;
use crate::part::Volume;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

pub const MAGIC: &[u8] = b"NXSB";
const VOLUME_MAGIC: &[u8] = b"APSB";
const CACHED_BLOCKS: usize = 64;
const MAX_CHECKPOINT_BLOCKS: u32 = 4096;
const MAX_VOLUMES: u32 = 100;
const NX_VERSION2: u64 = 0x2;
const NX_FUSION: u64 = 0x100;
const CASE_INSENSITIVE: u64 = 0x1;
const DATALESS_SNAPSHOTS: u64 = 0x2;
const NORMALIZATION_INSENSITIVE: u64 = 0x8;
const SEALED: u64 = 0x20;

pub struct Container {
    device: Volume,
    pub block_size: usize,
    pub blocks: u64,
    cache: BTreeMap<u64, Arc<Vec<u8>>>,
}

/// One volume of the container. `refused` names why it is not read, damage included (its tree is then meaningless).
pub struct Fs {
    pub name: String,
    pub refused: Option<&'static str>,
    pub case_insensitive: bool,
    pub tree: Tree,
}

impl Container {
    /// Bytes at `offset` of the partition.
    pub fn read_bytes(&self, offset: u64, out: &mut [u8]) -> Result<()> {
        // only a partial first or last sector goes through a buffer of its own
        let (mut sector, skip) = (offset / 512, (offset % 512) as usize);
        let mut partial = [0u8; 512];
        let mut out = out;
        if skip != 0 {
            self.device.read(sector, &mut partial)?;
            let (head, rest) = out.split_at_mut((512 - skip).min(out.len()));
            head.copy_from_slice(&partial[skip..skip + head.len()]);
            out = rest;
            sector += 1;
        }
        let whole = out.len() / 512 * 512;
        let (middle, tail) = out.split_at_mut(whole);
        if !middle.is_empty() {
            self.device.read(sector, middle)?;
        }
        if !tail.is_empty() {
            self.device.read(sector + whole as u64 / 512, &mut partial)?;
            tail.copy_from_slice(&partial[..tail.len()]);
        }
        Ok(())
    }

    /// The object block at `paddr`, its checksum verified.
    pub fn block(&mut self, paddr: u64) -> Result<Arc<Vec<u8>>> {
        if let Some(block) = self.cache.get(&paddr) {
            return Ok(block.clone());
        }
        if paddr >= self.blocks {
            return Err(BAD);
        }
        let mut block = alloc::vec![0u8; self.block_size];
        self.read_bytes(paddr.checked_mul(self.block_size as u64).ok_or(BAD)?, &mut block)?;
        if !format::checksum_ok(&block) {
            return Err("damaged APFS filesystem (bad checksum)");
        }
        if self.cache.len() >= CACHED_BLOCKS {
            self.cache.clear();
        }
        let block = Arc::new(block);
        self.cache.insert(paddr, block.clone());
        Ok(block)
    }

    /// Opens the container and returns it with its volumes. `first` is the start of the partition.
    pub fn open(device: &Volume, first: &[u8]) -> Result<(Container, Vec<Fs>)> {
        let block_size = le32(first, 36)? as usize;
        if !(4096..=65536).contains(&block_size) || !block_size.is_power_of_two() {
            return Err("damaged APFS superblock");
        }
        // until the newest superblock says how large the container is, the partition is the bound
        let blocks = device.sectors / (block_size as u64 / 512);
        let mut container = Container { device: device.clone(), block_size, blocks, cache: BTreeMap::new() };
        let superblock = container.newest_superblock()?;
        let volumes = container.volumes(&superblock)?;
        Ok((container, volumes))
    }

    /// Block 0 says where the checkpoints are; the valid superblock with the highest transaction there counts.
    fn newest_superblock(&mut self) -> Result<Arc<Vec<u8>>> {
        let zero = self.block(0)?;
        check_features(&zero)?;
        let count = le32(&zero, 104)?;
        if count & 0x8000_0000 != 0 {
            return Err("APFS with a fragmented checkpoint area: not supported");
        }
        if count == 0 || count > MAX_CHECKPOINT_BLOCKS {
            return Err(BAD);
        }
        let base = le64(&zero, 112)?;
        let mut newest: Option<(u64, Arc<Vec<u8>>)> = None;
        for i in 0..u64::from(count) {
            // checkpoint maps and half written blocks are passed over
            let Ok(block) = self.block(base.checked_add(i).ok_or(BAD)?) else { continue };
            let header = Header::read(&block)?;
            let superblock = header.kind == format::TYPE_SUPERBLOCK
                && block.get(32..36) == Some(MAGIC)
                && le32(&block, 36)? as usize == self.block_size;
            if superblock && newest.as_ref().is_none_or(|n| header.xid > n.0) {
                newest = Some((header.xid, block));
            }
        }
        let (_, block) = newest.ok_or("damaged APFS filesystem (no valid checkpoint)")?;
        check_features(&block)?;
        // the newest state counts: an older one that would fit is not used in its place
        let blocks = le64(&block, 40)?;
        if !(1..=self.blocks).contains(&blocks) {
            return Err("damaged APFS superblock (larger than the partition)");
        }
        self.blocks = blocks;
        Ok(block)
    }

    fn volumes(&mut self, superblock: &[u8]) -> Result<Vec<Fs>> {
        let xid = Header::read(superblock)?.xid;
        let map = self.omap(le64(superblock, 160)?, xid)?;
        let slots = le32(superblock, 180)?;
        if slots > MAX_VOLUMES {
            return Err(BAD);
        }
        let mut out = Vec::new();
        for i in 0..slots as usize {
            let oid = le64(superblock, 184 + 8 * i)?;
            if oid == 0 {
                continue;
            }
            // a damaged volume is named as such and does not keep the others from being read
            out.push(self.volume(map, oid).unwrap_or_else(Fs::damaged));
        }
        Ok(out)
    }

    fn volume(&mut self, map: Omap, oid: u64) -> Result<Fs> {
        let paddr = self.resolve(map, oid)?;
        let block = self.block(paddr)?;
        let header = Header::read(&block)?;
        if header.kind != format::TYPE_VOLUME || header.oid != oid || block.get(32..36) != Some(VOLUME_MAGIC) {
            return Err(BAD);
        }
        let block: &[u8] = &block;
        let features = le64(block, 56)?;
        let raw = block.get(704..960).ok_or(BAD)?;
        let name = String::from_utf8_lossy(raw.split(|&b| b == 0).next().unwrap_or_default()).into_owned();
        let known = CASE_INSENSITIVE | DATALESS_SNAPSHOTS | NORMALIZATION_INSENSITIVE | SEALED;
        let refused = if le64(block, 264)? & 0x1 == 0 {
            Some("encrypted APFS volume (FileVault): not supported")
        } else if features & SEALED != 0 {
            Some("sealed APFS system volume: not supported")
        } else if features & !known != 0 {
            Some("APFS volume with unsupported features")
        } else {
            None
        };
        let hashed = features & (CASE_INSENSITIVE | NORMALIZATION_INSENSITIVE) != 0;
        let mut tree = Tree { root: le64(block, 136)?, map: None, subtype: format::TYPE_FSTREE, hashed };
        if refused.is_none() {
            let volume_map: Omap = self.omap(le64(block, 128)?, map.xid)?;
            // the storage class in the type: physical trees need no map
            if le32(block, 116)? & 0x4000_0000 == 0 {
                tree.map = Some(volume_map);
            }
        }
        Ok(Fs { name, refused, case_insensitive: features & CASE_INSENSITIVE != 0, tree })
    }
}

impl Fs {
    fn damaged(reason: &'static str) -> Fs {
        let tree = Tree { root: 0, map: None, subtype: format::TYPE_FSTREE, hashed: false };
        Fs { name: String::new(), refused: Some(reason), case_insensitive: false, tree }
    }
}

fn check_features(superblock: &[u8]) -> Result<()> {
    let features = le64(superblock, 64)?;
    if features & NX_FUSION != 0 {
        return Err("APFS Fusion drive: not supported");
    }
    if features != NX_VERSION2 {
        return Err("APFS container with unsupported features");
    }
    Ok(())
}
