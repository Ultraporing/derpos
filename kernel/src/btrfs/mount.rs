//! Reading the superblock and setting the volume up.

use super::*;

/// Ok(None) means "this is not btrfs".
pub fn mount(volume: &Volume, writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
    if volume.sectors < 256 {
        return Ok(None);
    }
    let mut sb = alloc::vec![0u8; 4096];
    volume.read(SUPER_OFFSET / 512, &mut sb)?;
    if &sb[0x40..0x48] != b"_BHRfS_M" {
        return Ok(None);
    }
    let checksums = le16(&sb, 0xC4)? == 0;
    if checksums && le32(&sb, 0)? != crate::crc32c::crc32c(&sb[32..]) {
        return Err("damaged btrfs superblock (checksum)");
    }
    let (root, chunk_root, log_root) = (le64(&sb, 0x50)?, le64(&sb, 0x58)?, le64(&sb, 0x60)?);
    let (node_size, devices, incompat) = (le32(&sb, 0x94)? as usize, le64(&sb, 0x88)?, le64(&sb, 0xBC)?);
    let array_size = le32(&sb, 0xA0)? as usize;
    if !(4096..=65536).contains(&node_size) || !node_size.is_power_of_two() || array_size > 2048 {
        return Err("damaged btrfs superblock");
    }
    if incompat & UNSUPPORTED_INCOMPAT != 0 || devices != 1 {
        return Err("unsupported btrfs features (several devices, RAID5/6 or zoned)");
    }
    if log_root != 0 {
        return Err("btrfs log needs replay: boot Linux and unmount cleanly");
    }
    let mut btrfs = Btrfs {
        volume: volume.clone(),
        node_size,
        checksums,
        chunks: Vec::new(),
        root_tree: Tree { id: 1, bytenr: root },
        chunk_tree: Tree { id: CHUNK_TREE, bytenr: chunk_root },
        default_subvolume: 5,
        trees: Vec::new(),
        writable: false,
        last: None,
        txn: Transaction { superblock: sb.clone(), ..Transaction::default() },
    };
    // the first chunks come with the superblock, the rest from the chunk tree
    let array = sb.get(0x32B..0x32B + array_size).ok_or(BAD)?;
    let mut at = 0;
    while at + 17 + 48 <= array.len() {
        let key = Key::read(array, at)?;
        let stripes = le16(array, at + 17 + 44)? as usize;
        if key.kind != CHUNK_ITEM || stripes == 0 || at + 17 + 48 + stripes * 32 > array.len() {
            return Err(BAD);
        }
        btrfs.add_chunk(key.offset, &array[at + 17..])?;
        at += 17 + 48 + stripes * 32;
    }
    let chunk_tree = btrfs.chunk_tree;
    for (key, data) in btrfs.search(chunk_tree, Key::new(256, CHUNK_ITEM, 0), Key::new(256, CHUNK_ITEM, u64::MAX))? {
        btrfs.add_chunk(key.offset, &data)?;
    }
    // the default subvolume: normally the one with id 5
    let default = btrfs.search(btrfs.root_tree, Key::new(6, DIR_ITEM, 0), Key::new(6, DIR_ITEM, u64::MAX))?;
    if let Some((_, data)) = default.first() {
        let location = Key::read(data, 0)?;
        if location.kind == ROOT_ITEM {
            btrfs.default_subvolume = location.object;
        }
    }
    if btrfs.inode(Node { tree: btrfs.default_subvolume, ino: 256 })?.mode & 0xF000 != 0x4000 {
        return Err("damaged btrfs: no root directory");
    }
    if writable {
        btrfs.check_writable()?;
        btrfs.writable = true;
    }
    Ok(Some(Box::new(btrfs)))
}

impl Btrfs {
    fn add_chunk(&mut self, start: u64, item: &[u8]) -> Result<()> {
        let (length, kind) = (le64(item, 0)?, le64(item, 24)?);
        if kind & UNSUPPORTED_PROFILES != 0 {
            return Err("unsupported btrfs profile (RAID0, RAID10, RAID5 or RAID6)");
        }
        let physical = le64(item, 48 + 8)?; // the first stripe
        let mirror = if le16(item, 44)? > 1 { Some(le64(item, 48 + 32 + 8)?) } else { None };
        if length == 0 || self.chunks.iter().any(|c| c.start == start) {
            return Ok(());
        }
        self.chunks.push(Chunk { start, length, physical, mirror });
        Ok(())
    }
}
