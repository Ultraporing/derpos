//! Superblock check, mount and mkfs.

use super::*;

pub(super) fn super_valid(b: &[u8], slot: usize, max_blocks: u64) -> bool {
    if !block_ok(b, 1 + slot as u64, T_SUPER)
        || &b[32..40] != FS_MAGIC
        || rd32(b, 40) != 1
        || rd32(b, 44) != BS as u32
        || rd32(b, 76) != slot as u32
    {
        return false;
    }
    let (total, nb, height) = (rd64(b, 48), rd32(b, 72) as u64, rd32(b, 96) as usize);
    if total > max_blocks || total > MAX_BLOCKS || nb != total.div_ceil(BMB_BITS) {
        return false;
    }
    let fixed = AREA0 + 2 * nb;
    total > fixed
        && rd64(b, 56) == AREA0
        && rd64(b, 64) == AREA0 + nb
        && (1..=MAX_HEIGHT).contains(&height)
        && rd64(b, 80) >= fixed
        && rd64(b, 80) < total
        && rd64(b, 88) <= rd64(b, 16)
        && rd64(b, 104) > ROOT_OID
        && rd64(b, 112) <= total
}

/// Ok(None) means "this is not DerpFS".
pub fn mount(volume: &Volume, writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
    Ok(open(volume, writable)?.map(|fs| fs as Box<dyn FileSystem>))
}

/// Mounts as `mount`, keeping the concrete type (the checker needs it).
pub(super) fn open(volume: &Volume, writable: bool) -> Result<Option<Box<DerpFs>>> {
    if volume.sectors < 64 * SPB {
        return Ok(None);
    }
    let max_blocks = (volume.sectors - 1) / SPB;
    let mut supers = [[0u8; BS]; 2];
    let (mut magic, mut best) = (false, None::<usize>);
    for s in 0..2 {
        volume.read((1 + s as u64) * SPB, &mut supers[s])?;
        magic |= rd32(&supers[s], 0) == MAGIC && supers[s][24] == T_SUPER;
        if super_valid(&supers[s], s, max_blocks) && best.is_none_or(|b| rd64(&supers[s], 16) > rd64(&supers[b], 16)) {
            best = Some(s);
        }
    }
    let Some(slot) = best else {
        return if magic { Err("damaged DerpFS volume (no valid superblock)") } else { Ok(None) };
    };
    let sb = &supers[slot];
    let total = rd64(sb, 48);
    let nb = rd32(sb, 72) as usize;
    let work = State {
        root: rd64(sb, 80),
        root_gen: rd64(sb, 88),
        next_oid: rd64(sb, 104),
        used: rd64(sb, 112),
        height: rd32(sb, 96) as usize,
    };
    let fixed = AREA0 + 2 * nb as u64;
    let mut fs = Box::new(DerpFs {
        volume: volume.clone(),
        writable: false,
        failed: false,
        secure: false,
        total,
        fixed,
        generation: rd64(sb, 16),
        txn: 0,
        cursor: fixed,
        nb,
        slot,
        summary: rd32(sb, 100),
        uuid: [0; 16],
        label: [0; 32],
        work,
        committed: work,
        bits: Vec::new(),
        area: [Vec::new(), Vec::new()],
        area_crc: [Vec::new(), Vec::new()],
        area_valid: [false; 2],
        pending: Vec::new(),
        slots: zeroed(CACHE_SIZE)?,
        cache: zeroed(CACHE_SIZE * BS)?,
        clock: 0,
    });
    fs.uuid.copy_from_slice(&sb[120..136]);
    fs.label.copy_from_slice(&sb[136..168]);
    if fs.read_inode(ROOT_OID)?.0 != KIND_DIR {
        return Err("damaged DerpFS volume (root directory)");
    }
    if writable {
        fs.load_bitmaps(&supers, max_blocks)?;
        fs.writable = true;
    }
    Ok(Some(fs))
}

// ---------------------------------------------------------------- mkfs

/// Formats the volume as an empty DerpFS, destroying its contents.
pub fn format(volume: &Volume) -> Result<()> {
    let total = volume.sectors.saturating_sub(1) / SPB;
    if volume.sectors < 1 || total > MAX_BLOCKS {
        return Err("volume too large");
    }
    let nb = total.div_ceil(BMB_BITS);
    let fixed = AREA0 + 2 * nb;
    let root = fixed;
    if total < fixed + 64 {
        return Err("volume too small");
    }
    let write = |block: u64, data: &Block| volume.write(block * SPB, data);

    // Wipe old signatures: the first 64 KiB and the last sector.
    let mut b = [0u8; BS];
    for block in 0..AREA0 {
        write(block, &b)?;
    }
    volume.write(volume.sectors - 1, &b[..512])?;

    // Root leaf with the root directory's inode.
    set_nitems(&mut b, 1);
    wrkey(&mut b, HDR, mkkey(ROOT_OID, I_INODE, 0));
    wr16(&mut b, HDR + 16, INODE_SIZE as u16);
    b[HDR + 18..HDR + 18 + INODE_SIZE].copy_from_slice(&inode_value(KIND_DIR, 0, ROOT_OID, 1));
    seal(&mut b, root, 1, T_NODE);
    write(root, &b)?;

    // Bitmap area 0: the fixed blocks and the root leaf are in use.
    let mut summary = !0;
    for i in 0..nb {
        b.fill(0);
        let first = i * BMB_BITS;
        for block in first..(root + 1).min(first + BMB_BITS) {
            bit_put(&mut b[HDR..], block - first, true);
        }
        seal(&mut b, AREA0 + i, 1, T_BITMAP);
        write(AREA0 + i, &b)?;
        summary = crc32c::update(summary, &b[4..8]);
    }
    volume.flush()?;

    // Superblock slot 0, generation 1. Slot 1 stays zero.
    b.fill(0);
    b[32..40].copy_from_slice(FS_MAGIC);
    wr32(&mut b, 40, 1);
    wr32(&mut b, 44, BS as u32);
    wr64(&mut b, 48, total);
    wr64(&mut b, 56, AREA0);
    wr64(&mut b, 64, AREA0 + nb);
    wr32(&mut b, 72, nb as u32);
    wr64(&mut b, 80, root);
    wr64(&mut b, 88, 1);
    wr32(&mut b, 96, 1);
    wr32(&mut b, 100, !summary);
    wr64(&mut b, 104, ROOT_OID + 1);
    wr64(&mut b, 112, root + 1);
    let mut seed = cpu::rdtsc() ^ cpu::ticks() << 32 ^ (volume.disk as u64) << 16 ^ volume.number as u64;
    for byte in &mut b[120..136] {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *byte = (seed >> 56) as u8;
    }
    b[126] = b[126] & 0x0F | 0x40;
    b[128] = b[128] & 0x3F | 0x80;
    b[136..142].copy_from_slice(b"DerpOS");
    seal(&mut b, 1, 1, T_SUPER);
    write(1, &b)?;
    volume.flush()
}

/// Gives a volume another label, in one transaction.
pub fn set_label(volume: &Volume, label: &str) -> Result<()> {
    let mut to = [0u8; 32];
    to.get_mut(..label.len()).ok_or("label too long")?.copy_from_slice(label.as_bytes());
    let mut fs = open(volume, true)?.ok_or("not DerpFS")?;
    fs.transaction(|fs| {
        fs.label = to;
        Ok(())
    })
}
