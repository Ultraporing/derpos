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

/// One volume of the container. `refused` names why it is not read (its tree is then meaningless).
pub struct Fs {
    pub name: String,
    pub refused: Option<&'static str>,
    pub case_insensitive: bool,
    /// Names are stored with their hash (volumes that ignore case or normalization).
    pub hashed_names: bool,
    pub tree: Tree,
}

impl Container {
    /// Bytes at `offset` of the partition.
    pub fn read_bytes(&self, offset: u64, out: &mut [u8]) -> Result<()> {
        let skip = (offset % 512) as usize;
        if skip == 0 && out.len().is_multiple_of(512) {
            return self.device.read(offset / 512, out);
        }
        let mut buffer = alloc::vec![0u8; (skip + out.len()).div_ceil(512) * 512];
        self.device.read(offset / 512, &mut buffer)?;
        out.copy_from_slice(&buffer[skip..skip + out.len()]);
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
        let blocks = le64(first, 40)?;
        let fits = blocks.checked_mul(block_size as u64 / 512).is_some_and(|sectors| sectors <= device.sectors);
        if blocks == 0 || !fits {
            return Err("damaged APFS superblock (larger than the partition)");
        }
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
                && le32(&block, 36)? as usize == self.block_size
                && le64(&block, 40)? == self.blocks;
            if superblock && newest.as_ref().is_none_or(|n| header.xid > n.0) {
                newest = Some((header.xid, block));
            }
        }
        let (_, block) = newest.ok_or("damaged APFS filesystem (no valid checkpoint)")?;
        check_features(&block)?;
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
            let paddr = self.resolve(map, oid)?;
            let block = self.block(paddr)?;
            let header = Header::read(&block)?;
            if header.kind != format::TYPE_VOLUME || header.oid != oid || block.get(32..36) != Some(VOLUME_MAGIC) {
                return Err(BAD);
            }
            out.push(self.volume(&block, xid)?);
        }
        Ok(out)
    }

    fn volume(&mut self, block: &[u8], xid: u64) -> Result<Fs> {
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
        let mut tree = Tree { root: le64(block, 136)?, map: None, subtype: format::TYPE_FSTREE };
        if refused.is_none() {
            let map: Omap = self.omap(le64(block, 128)?, xid)?;
            // the storage class in the type: physical trees need no map
            if le32(block, 116)? & 0x4000_0000 == 0 {
                tree.map = Some(map);
            }
        }
        Ok(Fs {
            name,
            refused,
            case_insensitive: features & CASE_INSENSITIVE != 0,
            hashed_names: features & (CASE_INSENSITIVE | NORMALIZATION_INSENSITIVE) != 0,
            tree,
        })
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
