//! A file of many extents read in pieces must give what was written: the driver looks up the extents of a window of
//! the file at a time (btrfs), so pieces across and between windows, forwards and backwards, are compared.

use crate::disk::Disk;
use crate::ops::pattern;
use crate::part::Volume;
use crate::walk::Mount;

const SIZE: usize = 11 << 20;
const STEP: usize = 68 * 1024;

pub fn run(mount: Mount, image: &[u8]) -> Vec<String> {
    check(mount, image).err().into_iter().collect()
}

fn check(mount: Mount, image: &[u8]) -> Result<(), String> {
    let volume = Volume::new(Disk::new(image));
    let mut fs = mount(&volume, true)?.ok_or("not recognized")?;
    // every other block, then the gaps: extents that do not follow each other on the disk
    let mut model = vec![0u8; SIZE];
    fs.write_file("/pieces", &[])?;
    fs.set_len("/pieces", SIZE as u64)?;
    for start in [0, STEP] {
        for at in (start..SIZE).step_by(2 * STEP) {
            let data = pattern(at as u32, STEP.min(SIZE - at));
            fs.write_at("/pieces", at as u64, &data)?;
            model[at..at + data.len()].copy_from_slice(&data);
        }
    }
    let mut piece = vec![0; 200 * 1024];
    let forwards = (0..SIZE).step_by(150 * 1024);
    for at in forwards.clone().chain(forwards.rev()).chain([0, (4 << 20) - 1, (8 << 20) - 7, SIZE - 1, SIZE]) {
        let n = fs.read_at("/pieces", at as u64, &mut piece)?;
        if n != piece.len().min(SIZE - at) || piece[..n] != model[at..at + n] {
            return Err(format!("{n} bytes read at {at} differ from what was written"));
        }
    }
    if fs.read_file("/pieces")? != model {
        return Err("the whole file differs from what was written".into());
    }
    Ok(())
}
