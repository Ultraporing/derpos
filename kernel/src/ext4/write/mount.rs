//! Mount: checks that everything about the filesystem can be maintained.

use super::*;

/// Checks that everything about this filesystem can be maintained.
pub(in super::super) fn mount(ext: Ext4, superblock: [u8; 1024]) -> Result<Box<dyn FileSystem>> {
    let sb = &superblock;
    let (compat, incompat, ro_compat) = (rd32(sb, 0x5C), rd32(sb, 0x60), rd32(sb, 0x64));
    if rd32(sb, 0x4C) != 1 {
        return Err("writing needs a revision 1 ext4 filesystem");
    }
    if incompat & FILETYPE == 0 || incompat & EXTENTS_FEATURE == 0 {
        return Err("writing needs ext4 (extents and filetype); mount read-only");
    }
    if compat & !COMPAT_OK != 0 || incompat & !INCOMPAT_OK != 0 || ro_compat & !RO_COMPAT_OK != 0 {
        return Err("this ext4 has features DerpOS cannot maintain; mount read-only");
    }
    if rd16(sb, 0x3A) != 1 || rd32(sb, 0xE8) != 0 || rd32(sb, 0x194) != 0 {
        return Err("ext4 is not clean (unclean, errors or orphans): run e2fsck or Linux first");
    }
    if ro_compat & METADATA_CSUM != 0 && (sb[0x175] != 1 || rd32(sb, 0x3FC) != crc32c::update(!0, &sb[..0x3FC])) {
        return Err(CHECKSUM);
    }
    let bs = ext.block_size;
    let blocks =
        rd32(sb, 4) as u64 | if incompat & crate::ext4::IS_64BIT != 0 { (rd32(sb, 0x150) as u64) << 32 } else { 0 };
    let size_ok = incompat & crate::ext4::IS_64BIT == 0 || ext.descriptor_size == 64;
    if bs > 4096 || blocks != ext.blocks || !size_ok {
        return Err("unsupported ext4 geometry for writing (or filesystem larger than the volume)");
    }
    let (bpg, ipg) = (ext.blocks_per_group as u64, ext.inodes_per_group as u64);
    if ext.first_data_block != (bs == 1024) as u64
        || blocks <= ext.first_data_block
        || bpg > bs as u64 * 8
        || ipg > bs as u64 * 8
        || bpg % 8 != 0
        || ipg % 8 != 0
        || rd32(sb, 0x24) as u64 != bpg // clusters per group
        || ext.inode_size * ipg as usize % bs != 0
    {
        return Err("damaged ext4 superblock");
    }
    let groups = (blocks - ext.first_data_block).div_ceil(bpg);
    if groups > 1 << 18 || groups * ipg != ext.inodes as u64 {
        return Err("unsupported or damaged ext4 group layout");
    }
    let seed = if incompat & CSUM_SEED != 0 { rd32(sb, 0x270) } else { crc32c::update(!0, &sb[0x68..0x78]) };
    let time = [0x2C, 0x30, 0x40, 0x108].iter().map(|&at| rd32(sb, at)).max().unwrap_or(0);
    let mut w = Writer {
        ext,
        superblock,
        compat,
        ro_compat,
        seed,
        groups: groups as u32,
        first_inode: rd32(&superblock, 0x54),
        reserved_areas: Vec::new(),
        // No clock driver: the latest time the superblock knows. Deletion
        // times must also not look like inode numbers (orphan list).
        time: time.max(1_767_225_600),
        failed: false,
    };
    if w.first_inode < 11 || w.first_inode > w.ext.inodes || w.time <= w.ext.inodes {
        return Err("damaged or unsupported ext4 superblock");
    }

    // Where the metadata is. This also verifies every group descriptor.
    let gdt_blocks = (groups * w.ext.descriptor_size as u64).div_ceil(bs as u64);
    let grown = if compat & RESIZE_INODE != 0 { rd16(&w.superblock, 0xCE) as u64 } else { 0 };
    let table_blocks = ipg * w.ext.inode_size as u64 / bs as u64;
    let mut areas = Vec::new();
    let tx = w.new_tx();
    for group in 0..w.groups {
        let backup = if compat & SPARSE_SUPER2 != 0 {
            group == 0 || group == rd32(&w.superblock, 0x24C) || group == rd32(&w.superblock, 0x250)
        } else {
            w.ext.group_has_super(group)
        };
        if backup {
            let start = w.group_start(group);
            areas.push((start, (start + 1 + gdt_blocks + grown).min(blocks)));
        }
        let d = w.descriptor(&tx, group)?;
        for (at, length) in w.locations(&d).into_iter().zip([1, 1, table_blocks]) {
            if at <= w.ext.first_data_block || at >= blocks || length > blocks - at {
                return Err("damaged ext4 group descriptor");
            }
            areas.push((at, at + length));
        }
    }
    let merge = |areas: &mut Vec<(u64, u64)>| {
        areas.sort_unstable();
        let mut out: Vec<(u64, u64)> = Vec::new();
        for &(from, to) in areas.iter() {
            match out.last_mut() {
                Some(last) if from <= last.1 => last.1 = last.1.max(to),
                _ => out.push((from, to)),
            }
        }
        out
    };
    w.reserved_areas = merge(&mut areas);

    if compat & HAS_JOURNAL != 0 {
        let number = rd32(&w.superblock, 0xE0);
        if number == 0 {
            return Err("external journal not supported for writing");
        }
        let journal = w.load(&tx, number)?;
        let (first, journal_areas) = if journal.flags() & EXTENTS != 0 {
            let (extents, index) = w.extents(&tx, &journal)?;
            let first = extents.first().filter(|x| x.logical == 0).ok_or(DAMAGED)?.physical;
            let mut list: Vec<(u64, u64)> =
                extents.iter().map(|x| (x.physical, x.physical.saturating_add(x.length))).collect();
            list.extend(index.iter().map(|&b| (b, b.saturating_add(1))));
            (first, list)
        } else {
            (rd32(&journal.raw, 0x28) as u64, Vec::new())
        };
        let header = w.ext.block(first)?;
        let big = |at: usize| u32::from_be_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]]);
        // Magic, then s_start (0: nothing to replay) and s_errno.
        if first == 0 || big(0) != 0xC03B_3998 {
            return Err("damaged ext4 journal");
        }
        if big(0x1C) != 0 || big(0x20) != 0 {
            return Err("ext4 journal is not empty: boot Linux once and shut it down cleanly");
        }
        areas = w.reserved_areas.clone();
        areas.extend(journal_areas);
        // No file operation may free or reuse journal blocks.
        w.reserved_areas = merge(&mut areas);
    }
    if w.load(&tx, ROOT)?.kind() != TYPE_DIR {
        return Err("damaged ext4: no root directory");
    }
    drop(tx);
    Ok(Box::new(w))
}
