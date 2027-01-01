//! Checks of single rules: btrfs cuts a file of very many extents in several transactions, and HFS+ keeps the names
//! of its journal in the root folder only.

use crate::btrfs::trim::STEP;
use crate::disk::{Disk, Event};
use crate::ops::pattern;
use crate::part::Volume;
use crate::powercut::{apply, cuts, sample};
use crate::walk::{self, Mount};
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

/// A fresh journal is set up only where the volume's `.journal` file lies: a journal info block that points anywhere
/// else (free space, the catalog) gets the volume refused, and nothing written.
pub fn journal_elsewhere(mount: Mount, image: &[u8]) -> Vec<String> {
    let header = &image[1024..1536];
    let be32 = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().unwrap());
    let (block_size, total) = (u64::from(be32(40)), u64::from(be32(44)));
    let info = u64::from(be32(12)) * block_size;
    let catalog = u64::from(be32(272 + 16)) * block_size;
    let mut found = Vec::new();
    for (what, place) in [("free space", total / 4 * 3 * block_size), ("the catalog", catalog)] {
        let mut disk = Disk::new(image);
        let mut block = image[info as usize..][..512].to_vec();
        block[36..44].copy_from_slice(&place.to_be_bytes());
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

/// The volume of `fshost/btrfs-cut`, made by Linux: `/locked` (append-only) holds the file `frag` of 60 extents, and
/// `/pre` has as many and preallocated room past its end. Cut in pieces, a removal that is refused must not have cut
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
    // many fragments again, then no metadata room for anything new
    let mut model = vec![0u8; (2 * PIECES - 1) * PIECE];
    fs.write_file("/again", &[])?;
    for i in 0..PIECES {
        let data = pattern(i as u32, PIECE);
        fs.write_at("/again", (2 * i * PIECE) as u64, &data)?;
        model[2 * i * PIECE..][..PIECE].copy_from_slice(&data);
    }
    let full = (0..200_000).find_map(|i| fs.write_file(&format!("/fill-{i}"), &pattern(i, 2000)).err());
    let full = full.ok_or("the volume did not fill up")?;
    fs.set_len("/again", 50 * PIECE as u64).map_err(|e| format!("shorten on a full volume ({full}): {e}"))?;
    fs.remove("/again").map_err(|e| format!("remove on a full volume ({full}): {e}"))?;
    Ok(())
}
