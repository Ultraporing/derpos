//! Checks of single rules: btrfs cuts a file of very many extents in several transactions, and HFS+ keeps the names
//! of its journal in the root folder only.

use crate::btrfs::trim::STEP;
use crate::disk::{Disk, Event};
use crate::ops::pattern;
use crate::part::Volume;
use crate::powercut::{apply, cuts, sample};
use crate::walk::{self, Mount};
use crate::xfs::DATA_BLOCKS;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

const PIECE: usize = 4096;
const PIECES: usize = 60;

/// A file of `PIECES` extents with holes between them.
fn fragmented(mount: Mount, image: &[u8]) -> Result<(Volume, Vec<u8>), String> {
    let volume = Volume::new(Disk::new(image));
    let mut fs = mount(&volume, true)?.ok_or("not recognized")?;
    let mut model = vec![0u8; (2 * PIECES - 1) * PIECE];
    fs.write_file("/cut", &[])?;
    for i in 0..PIECES {
        let data = pattern(i as u32, PIECE);
        fs.write_at("/cut", (2 * i * PIECE) as u64, &data)?;
        model[2 * i * PIECE..][..PIECE].copy_from_slice(&data);
    }
    Ok((volume, model))
}

/// Shortens (`len`) or removes (`None`) the file, then looks at what power cuts during that leave: the file is gone
/// only for a removal, else it is what was written up to some length, at least the one asked for.
fn cut_file(mount: Mount, image: &[u8], len: Option<usize>) -> Result<(), String> {
    let (volume, model) = fragmented(mount, image)?;
    let mut disk = volume.disk.lock().unwrap().clone();
    let log = Arc::new(Mutex::new(Vec::new()));
    volume.disk.lock().unwrap().log = Some(log.clone());
    let mut fs = mount(&volume, true)?.ok_or("not recognized")?;
    match len {
        Some(len) => fs.set_len("/cut", len as u64)?,
        None => fs.remove("/cut")?,
    }
    match (len, fs.read_file("/cut")) {
        (Some(len), Ok(data)) if data == model[..len] => {}
        (None, Err("not found")) => {}
        _ => return Err(format!("wrong content after the change to {len:?}")),
    }
    let events = std::mem::take(&mut *log.lock().unwrap());
    let transactions = events.iter().filter(|e| matches!(e, Event::Flush)).count();
    if transactions < 6 {
        return Err("the change was not made in pieces".into());
    }
    let all = cuts(&events);
    let mut applied = 0;
    for n in sample(&all, 200) {
        let cut = &all[n];
        while applied < cut.whole {
            if let Event::Write { data, .. } = &events[applied] {
                apply(&mut disk, &events[applied], data.len() / 512);
            }
            applied += 1;
        }
        let mut state = disk.clone();
        for &(i, sectors) in &cut.also {
            apply(&mut state, &events[i], sectors);
        }
        let volume = Volume::new(state);
        let mut fs = mount(&volume, true)?.ok_or("not recognized")?;
        match fs.read_file("/cut") {
            Ok(data) if data.len() >= len.unwrap_or(0) && model.starts_with(&data) => {}
            Err("not found") if len.is_none() => {}
            other => return Err(format!("cut {n}: {:?}", other.map(|d| d.len()))),
        }
        if walk::has_errors(&walk::read(mount, &volume.disk.lock().unwrap())?) {
            return Err(format!("cut {n}: the volume has errors"));
        }
    }
    Ok(())
}

pub fn btrfs_cut(mount: Mount, image: &[u8]) -> Vec<String> {
    let step = STEP.swap(8, Ordering::Relaxed);
    let found = [Some(5 * PIECE + 77), Some(0), None].into_iter().filter_map(|len| cut_file(mount, image, len).err());
    let found = found.collect();
    STEP.store(step, Ordering::Relaxed);
    found
}

pub fn journal_names(mount: Mount, image: &[u8]) -> Vec<String> {
    let check = || -> Result<(), String> {
        let volume = Volume::new(Disk::new(image));
        let mut fs = mount(&volume, true)?.ok_or("not recognized")?;
        fs.mkdir("/sub")?;
        for name in ["/sub/.journal", "/sub/.journal_info_block"] {
            fs.write_file(name, b"an ordinary file")?;
            fs.remove(name)?;
        }
        for name in ["/.journal", "/.journal_info_block"] {
            if fs.remove(name).is_ok() || fs.write_file(name, b"x").is_ok() {
                return Err(format!("{name} of the root folder was changed"));
            }
        }
        Ok(())
    };
    check().err().into_iter().collect()
}

/// A fresh journal is set up only where the volume's `.journal` file lies and with a size of whole sectors: a journal
/// info block that says anything else (free space, the catalog) gets the volume refused, and nothing written.
pub fn journal_elsewhere(mount: Mount, image: &[u8]) -> Vec<String> {
    let header = &image[1024..1536];
    let be32 = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().unwrap());
    let (block_size, total) = (u64::from(be32(40)), u64::from(be32(44)));
    let info = u64::from(be32(12)) * block_size;
    let catalog = u64::from(be32(272 + 16)) * block_size;
    let mut found = Vec::new();
    // (the last: a size that is no whole number of sectors)
    let size = u64::from_be_bytes(image[info as usize + 44..][..8].try_into().unwrap());
    let at = u64::from_be_bytes(image[info as usize + 36..][..8].try_into().unwrap());
    let cases = [
        ("free space", total / 4 * 3 * block_size, size),
        ("the catalog", catalog, size),
        ("a ring of half sectors", at, size - 256),
    ];
    for (what, place, size) in cases {
        let mut disk = Disk::new(image);
        let mut block = image[info as usize..][..512].to_vec();
        block[36..44].copy_from_slice(&place.to_be_bytes());
        block[44..52].copy_from_slice(&size.to_be_bytes());
        disk.patch(info / 512, &block);
        let volume = Volume::new(disk);
        let mounted = mount(&volume, true).map(|_| ());
        let writes = volume.disk.lock().unwrap().writes;
        if mounted.is_ok() || writes != 0 {
            found.push(format!("journal in {what}: {mounted:?}, {writes} writes"));
        }
    }
    found
}

/// The volume of `fshost/btrfs-cut`, made by Linux: `/locked` (append-only) holds the file `frag` of 60 extents,
/// `/pre` has as many and preallocated room past its end, and `/room` is one sector with 30 preallocated pieces past
/// its end. Cut in pieces, a removal that is refused must not have cut
/// anything, shortening must never make a file longer on the way, and a full volume must not refuse either.
pub fn btrfs_cut_refusals(mount: Mount, image: &[u8]) -> Vec<String> {
    let step = STEP.swap(8, Ordering::Relaxed);
    let found = refusals(mount, image).err().into_iter().collect();
    STEP.store(step, Ordering::Relaxed);
    found
}

fn refusals(mount: Mount, image: &[u8]) -> Result<(), String> {
    let volume = Volume::new(Disk::new(image));
    let mut fs = mount(&volume, true)?.ok_or("not recognized")?;
    let writes = || volume.disk.lock().unwrap().writes;
    let frag = fs.read_file("/locked/frag")?;
    if fs.remove("/locked/frag").is_ok() || writes() != 0 || fs.read_file("/locked/frag")? != frag {
        return Err("a file of an append-only folder was cut before its removal was refused".into());
    }
    let pre = fs.read_file("/pre")?;
    let mut disk = volume.disk.lock().unwrap().clone();
    let log = Arc::new(Mutex::new(Vec::new()));
    volume.disk.lock().unwrap().log = Some(log.clone());
    let len = 100_000;
    fs.set_len("/pre", len as u64)?;
    volume.disk.lock().unwrap().log = None;
    if fs.read_file("/pre")? != pre[..len] {
        return Err("shortening a file with preallocated room gave other content".into());
    }
    // every state on the way: never longer than before
    for event in std::mem::take(&mut *log.lock().unwrap()) {
        match &event {
            Event::Write { data, .. } => apply(&mut disk, &event, data.len() / 512),
            Event::Flush => {
                let size = mount(&Volume::new(disk.clone()), false)?.ok_or("not recognized")?.stat("/pre")?.size;
                if size > pre.len() as u64 || size < len as u64 {
                    return Err(format!("{size} bytes on the way from {} down to {len}", pre.len()));
                }
            }
        }
    }
    // preallocated pieces past the end go in transactions of their own, and the file never grows up to them
    let room = fs.read_file("/room").map_err(|e| format!("read /room: {e}"))?;
    let start = volume.disk.lock().unwrap().clone();
    for len in [Some(100), None] {
        let log = Arc::new(Mutex::new(Vec::new()));
        volume.disk.lock().unwrap().log = Some(log.clone());
        let mut disk = volume.disk.lock().unwrap().clone();
        match len {
            Some(len) => fs.set_len("/room", len).map_err(|e| format!("shorten /room: {e}"))?,
            None => fs.remove("/room").map_err(|e| format!("remove /room: {e}"))?,
        }
        volume.disk.lock().unwrap().log = None;
        let events = std::mem::take(&mut *log.lock().unwrap());
        if events.iter().filter(|e| matches!(e, Event::Flush)).count() < 6 {
            return Err("preallocated room past the end was not let go of in pieces".into());
        }
        for event in &events {
            match event {
                Event::Write { data, .. } => apply(&mut disk, event, data.len() / 512),
                Event::Flush => {
                    match mount(&Volume::new(disk.clone()), false)?.ok_or("not recognized")?.stat("/room") {
                        Ok(e) if e.size <= room.len() as u64 => {}
                        Err("not found") if len.is_none() => {}
                        other => return Err(format!("/room on the way: {:?}", other.map(|e| e.size))),
                    }
                }
            }
        }
        if len.is_some() {
            if fs.read_file("/room")? != room[..100] {
                return Err("shortening a file with preallocated pieces gave other content".into());
            }
            // the pieces are gone now: make the removal below meet them again
            volume.disk.lock().unwrap().clone_from(&start);
            fs = mount(&volume, true)?.ok_or("not recognized")?;
        }
    }
    // many fragments again, then no metadata room for anything new
    let mut model = vec![0u8; (2 * PIECES - 1) * PIECE];
    fs.write_file("/again", &[]).map_err(|e| format!("again: {e}"))?;
    for i in 0..PIECES {
        let data = pattern(i as u32, PIECE);
        fs.write_at("/again", (2 * i * PIECE) as u64, &data).map_err(|e| format!("piece {i} of /again: {e}"))?;
        model[2 * i * PIECE..][..PIECE].copy_from_slice(&data);
    }
    let full = (0..200_000).find_map(|i| fs.write_file(&format!("/fill-{i}"), &pattern(i, 2000)).err());
    let full = full.ok_or("the volume did not fill up")?;
    fs.set_len("/again", 50 * PIECE as u64).map_err(|e| format!("shorten on a full volume ({full}): {e}"))?;
    fs.remove("/again").map_err(|e| format!("remove on a full volume ({full}): {e}"))?;
    Ok(())
}

/// Gives every item of `kind` that `change` takes, in every tree block of the image, a new content, and the block its
/// checksum again (old copies of a block change too, which does no harm).
fn patch_items(image: &mut [u8], kind: u8, change: impl Fn(u64, u64, &mut [u8]) -> bool) -> usize {
    let le = |d: &[u8], at: usize, n: usize| d[at..at + n].iter().rev().fold(0u64, |v, &b| v << 8 | u64::from(b));
    // node size and file system ID, from the superblock
    let node = le(image, 0x10094, 4) as usize;
    let fsid: [u8; 16] = image[0x10020..0x10030].try_into().unwrap();
    let mut changed = 0;
    for at in (0x11000..image.len().saturating_sub(node - 1)).step_by(4096) {
        let block = &mut image[at..at + node];
        if block[32..48] != fsid || block[100] != 0 {
            continue;
        }
        let mut touched = false;
        for i in 0..(le(block, 96, 4) as usize).min((node - 101) / 25) {
            let head = 101 + i * 25;
            let (object, offset) = (le(block, head, 8), le(block, head + 9, 8));
            let (data, size) = (101 + le(block, head + 17, 4) as usize, le(block, head + 21, 4) as usize);
            if block[head + 8] == kind && data + size <= node && change(object, offset, &mut block[data..data + size]) {
                touched = true;
                changed += 1;
            }
        }
        if touched {
            let sum = !crate::crc32c::update(!0, &block[32..]);
            block[..4].copy_from_slice(&sum.to_le_bytes());
        }
    }
    changed
}

/// A damaged extent item must not keep a file from being removed where nothing is cut beforehand, and a folder whose
/// size is wrong must refuse the removal of a file of many extents before anything of it is cut.
pub fn btrfs_damaged(mount: Mount, image: &[u8]) -> Vec<String> {
    let check = || -> Result<(), String> {
        const FAR: u64 = 1000 * PIECE as u64;
        let (volume, _) = fragmented(mount, image)?;
        let mut fs = mount(&volume, true)?.ok_or("not recognized")?;
        fs.write_file("/dmg", &[])?;
        fs.write_at("/dmg", FAR, &pattern(1, PIECE))?;
        drop(fs);
        let made = volume.disk.lock().unwrap().image();
        let mut damaged = made.clone();
        let found = patch_items(&mut damaged, 108, |_, offset, data| {
            let take = offset == FAR && data.len() == 53;
            if take {
                data[18] = 1;
            }
            take
        });
        let volume = Volume::new(Disk::new(&damaged));
        let mut fs = mount(&volume, true)?.ok_or("not recognized")?;
        if found == 0 || fs.read_file("/dmg").is_ok() {
            return Err("the extent item was not damaged".into());
        }
        fs.remove("/dmg").map_err(|e| format!("a file with a damaged extent item was not removed: {e}"))?;
        // the size of the root folder (inode 256)
        let mut damaged = made;
        patch_items(&mut damaged, 1, |object, _, data| {
            let take = object == 256 && data.len() >= 160 && data[52..56] == 0o040_755u32.to_le_bytes();
            if take {
                data[16..24].fill(0);
            }
            take
        });
        let volume = Volume::new(Disk::new(&damaged));
        let mut fs = mount(&volume, true)?.ok_or("not recognized")?;
        let before = fs.read_file("/cut")?;
        let step = STEP.swap(8, Ordering::Relaxed);
        let removed = fs.remove("/cut");
        STEP.store(step, Ordering::Relaxed);
        let writes = volume.disk.lock().unwrap().writes;
        if removed.is_ok() || writes != 0 || fs.read_file("/cut")? != before {
            return Err(format!("removal from a folder of a wrong size: {removed:?}, {writes} writes"));
        }
        Ok(())
    };
    check().err().into_iter().collect()
}

/// A folder is refused an entry that would make it bigger than DerpOS changes, before anything is written: all that
/// is in it can still be removed, and it takes names again.
pub fn xfs_folder_limit(mount: Mount, image: &[u8]) -> Vec<String> {
    let blocks = DATA_BLOCKS.swap(3, Ordering::Relaxed);
    let check = || -> Result<(), String> {
        let volume = Volume::new(Disk::new(image));
        let mut fs = mount(&volume, true)?.ok_or("not recognized")?;
        fs.mkdir("/limit")?;
        let name = |i: usize| format!("/limit/{i:0200}");
        let full = (0..1000).find_map(|i| fs.write_file(&name(i), b"x").err().map(|e| (i, e)));
        let (count, _) = full.filter(|f| f.1.contains("too many entries")).ok_or(format!("not refused: {full:?}"))?;
        if fs.list("/limit")?.len() != count {
            return Err("the refused name changed the folder".into());
        }
        for i in 0..count {
            fs.remove(&name(i)).map_err(|e| format!("remove entry {i} of {count} from the full folder: {e}"))?;
        }
        fs.write_file(&name(0), b"again")?;
        Ok(())
    };
    let found = check().err().into_iter().collect();
    DATA_BLOCKS.store(blocks, Ordering::Relaxed);
    found
}
