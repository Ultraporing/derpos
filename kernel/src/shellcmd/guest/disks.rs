//! Where the guest's disks are read from: a volume that DerpOS has given up for the run, or an image file. There is
//! no way to write either of them.

use crate::files::{Files, GuestVolume};
use crate::mem;
use crate::vm::guest::{Backing, SECTOR};
use alloc::string::String;
use alloc::vec::Vec;

pub enum Source {
    Volume(GuestVolume),
    /// A small image, read into memory.
    Image(Vec<u8>),
    /// A large image, read where the guest asks.
    File(String, u64),
}

impl Source {
    /// The volume `name` (lsblk), or the image file at that path.
    pub fn open(files: &mut Files, name: &str) -> Result<Source, &'static str> {
        if files.volume_id(name).is_ok() {
            return files.guest_volume(name).map(Source::Volume);
        }
        let size = files.stat(name)?.size;
        if size < SECTOR as u64 {
            return Err("too small for a disk image");
        }
        if size <= mem::spare() as u64 / 4 {
            return files.read(name).map(Source::Image);
        }
        Ok(Source::File(String::from(name), size))
    }

    pub fn sectors(&self) -> u64 {
        match self {
            Source::Volume(v) => v.volume.sectors,
            Source::Image(data) => (data.len() / SECTOR) as u64,
            Source::File(_, size) => size / SECTOR as u64,
        }
    }
}

pub struct Disks<'a> {
    files: &'a mut Files,
    sources: Vec<Source>,
}

impl<'a> Disks<'a> {
    pub fn new(files: &'a mut Files, sources: Vec<Source>) -> Disks<'a> {
        Disks { files, sources }
    }
}

impl Backing for Disks<'_> {
    fn read(&mut self, disk: usize, sector: u64, out: &mut [u8]) -> bool {
        let at = sector.saturating_mul(SECTOR as u64);
        match self.sources.get(disk) {
            Some(Source::Volume(v)) => v.volume.read(sector, out).is_ok(),
            Some(Source::Image(data)) => {
                let from = usize::try_from(at).ok().and_then(|a| data.get(a..a.checked_add(out.len())?));
                from.map(|from| out.copy_from_slice(from)).is_some()
            }
            Some(Source::File(path, _)) => {
                let mut done = 0;
                while done < out.len() {
                    match self.files.read_at(path, at + done as u64, &mut out[done..]) {
                        Ok(n) if n > 0 => done += n,
                        _ => return false,
                    }
                }
                true
            }
            None => false,
        }
    }
}
