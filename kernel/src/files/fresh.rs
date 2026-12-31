//! A volume opened read-only next to the mounted ones (`Files::open_read_only`: drives of `dos`, the look at
//! installed systems, a guest's volume). Its driver is not told about writes through another one (the same volume
//! mounted read-write), so table sectors, tree roots and the like it keeps would be those of the old state. It is
//! therefore set up again as soon as the volume was written to.

use super::{DRIVERS, Files, Mounter, claims};
use crate::block::Result;
use crate::fs::{DirEntry, FileSystem, Space};
use crate::part::Volume;
use alloc::boxed::Box;
use alloc::vec::Vec;

struct Fresh {
    volume: Volume,
    mount: Mounter,
    fs: Box<dyn FileSystem>,
    /// `Volume::writes` when `fs` was set up.
    writes: u64,
}

impl Fresh {
    /// Ok(None): the driver does not recognize the volume.
    fn new(volume: &Volume, mount: Mounter) -> Result<Option<Box<dyn FileSystem>>> {
        let writes = volume.writes(); // before the driver reads anything
        let Some(fs) = mount(volume, false)? else { return Ok(None) };
        Ok(Some(Box::new(Fresh { volume: volume.clone(), mount, fs, writes })))
    }

    fn current(&mut self) -> Result<&mut dyn FileSystem> {
        let writes = self.volume.writes();
        if writes != self.writes {
            self.fs = (self.mount)(&self.volume, false)?.ok_or("the volume was overwritten")?;
            self.writes = writes;
        }
        Ok(self.fs.as_mut())
    }
}

impl FileSystem for Fresh {
    fn name(&self) -> &'static str {
        self.fs.name()
    }
    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        self.current()?.list(path)
    }
    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        self.current()?.read_file(path)
    }
    fn stat(&mut self, path: &str) -> Result<DirEntry> {
        self.current()?.stat(path)
    }
    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize> {
        self.current()?.read_at(path, offset, out)
    }
    fn space(&mut self) -> Option<Space> {
        self.current().ok()?.space()
    }
    fn ranges(&self) -> bool {
        self.fs.ranges()
    }
    fn case_sensitive(&self) -> bool {
        self.fs.case_sensitive()
    }
    fn links(&self) -> bool {
        self.fs.links()
    }
}

impl Files {
    /// Opens a volume of `lsblk` read-only next to the mounted one. Nothing is mounted.
    pub fn open_read_only(&mut self, name: &str) -> Result<Box<dyn FileSystem>> {
        self.sync_volumes();
        let at = self.find_volume(name)?;
        let volume = self.volumes[at].clone();
        if volume.foreign().is_some() {
            return Err("no supported filesystem");
        }
        for (driver, mount) in DRIVERS {
            match Fresh::new(&volume, mount) {
                Ok(Some(fs)) => return Ok(fs),
                Err(reason) if super::places::refusal_is_final(driver) => return Err(reason),
                _ => {}
            }
        }
        Err("no supported filesystem")
    }

    /// As `open_read_only` for a drive of a program: until the claim is dropped, no other console mounts the volume
    /// read-write, and one that has it so refuses this, unless this console uses that very mount (its own, or one of
    /// the desktop's that a terminal borrows: the claim then holds after the desktop lets go).
    pub fn open_drive(&mut self, name: &str) -> Result<(Box<dyn FileSystem>, claims::Reader)> {
        self.sync_volumes();
        let id = self.volume_id(name)?;
        let claim = claims::reader(&id, self.is_mounted(&id))?;
        Ok((self.open_read_only(&id)?, claim))
    }
}

/// A driver that remembers a sector from when it was set up sees a write made through another one.
pub fn selftest() -> bool {
    struct Kept(u8);
    impl FileSystem for Kept {
        fn name(&self) -> &'static str {
            "kept sector"
        }
        fn list(&mut self, _path: &str) -> Result<Vec<DirEntry>> {
            Ok(Vec::new())
        }
        fn read_file(&mut self, _path: &str) -> Result<Vec<u8>> {
            Ok(alloc::vec![self.0])
        }
    }
    fn mount(volume: &Volume, _writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
        let mut sector = [0u8; 512];
        volume.read(0, &mut sector)?;
        Ok(Some(Box::new(Kept(sector[0]))))
    }
    let volume = Volume::in_memory(8);
    let Ok(Some(mut fs)) = Fresh::new(&volume, mount) else { return false };
    let read = |fs: &mut Box<dyn FileSystem>| fs.read_file("/").ok().and_then(|data| data.first().copied());
    read(&mut fs) == Some(0) && volume.write(0, &[7; 512]).is_ok() && read(&mut fs) == Some(7)
}
