//! Copying and comparing the content of files, from one volume to another too. A copy that fails (full volume, read
//! error, stick pulled out) leaves no half file under the final name, and a file that was there before stays.

use super::Files;
use super::route::Spot;
use super::tree::{MAX_DEPTH, TOO_DEEP, real};
use crate::block::Result;
use crate::fs::Kind;
use crate::println;
use alloc::format;
use alloc::vec::Vec;

/// How much of a file is copied or compared at a time.
const CHUNK: usize = 1 << 20;

const DIFFERS: &str = "the copy does not match, the original is kept";

impl Files {
    /// Copies the content of one file. Where both file systems reach into files it goes piece by piece, so that a
    /// big file need not fit in memory: under a spare name that takes the place of `to` at the end where the file
    /// system can rename; else straight to a new name, and an existing file is replaced by one call of its driver,
    /// which finds the room for the new content before it lets go of the old one.
    pub(super) fn copy_file(&mut self, from: &Spot, to: &Spot) -> Result<()> {
        let from = self.resolve(from)?;
        self.keep_private(&from)?;
        let entry = self.fs_on(&from)?.stat(&from.path)?;
        if matches!(entry.kind, Kind::Directory) {
            return Err("this is a folder");
        }
        if self.in_pieces(&from, to, entry.size)? {
            let taken = self.has(to);
            if self.fs_on(to)?.renames() {
                return self.copy_and_swap(&from, to, entry.size, taken);
            }
            if !taken {
                return self.copy_pieces(&from, to, entry.size);
            }
            let room = usize::try_from(entry.size).map(|size| Vec::<u8>::new().try_reserve_exact(size));
            if !matches!(room, Ok(Ok(()))) {
                return Err("too large to replace a file on this file system: remove the target first");
            }
        }
        let data = self.fs_on(&from)?.read_file(&from.path)?;
        self.fs_on(to)?.write_file(&to.path, &data)
    }

    /// Copies to the free name `to`; what was written is removed again if that fails.
    fn copy_pieces(&mut self, from: &Spot, to: &Spot, size: u64) -> Result<()> {
        self.fs_on(to)?.write_file(&to.path, &[])?;
        let done = self.fill_pieces(from, to, size);
        if done.is_err() {
            let _ = self.fs_on(to).and_then(|mut fs| fs.remove(&to.path));
        }
        done
    }

    fn fill_pieces(&mut self, from: &Spot, to: &Spot, size: u64) -> Result<()> {
        let mut block = alloc::vec![0u8; CHUNK];
        let mut at = 0;
        while at < size {
            let n = self.fs_on(from)?.read_at(&from.path, at, &mut block)?;
            if n == 0 {
                return Err("the file ended early");
            }
            self.fs_on(to)?.write_at(&to.path, at, &block[..n])?;
            at += n as u64;
        }
        Ok(())
    }

    /// Copies under a spare name, then swaps names: the old file goes only when the new one is in its place.
    fn copy_and_swap(&mut self, from: &Spot, to: &Spot, size: u64, taken: bool) -> Result<()> {
        if taken {
            // a write protected file or a folder is refused before the long copy: this changes nothing
            let mut fs = self.fs_on(to)?;
            let old = fs.stat(&to.path)?.size;
            fs.set_len(&to.path, old)?;
        }
        let new = self.spare_name(to)?;
        self.copy_pieces(from, &new, size)?;
        self.swap_in(&new, to, taken)
    }

    /// Removes the finished copy after a rename to `to` failed. A rename that broke off halfway leaves two names for
    /// one file, and removing one would free the data of the other: then both stay.
    fn drop_copy(&mut self, new: &Spot, to: &Spot) {
        if self.has(to) {
            println!("{} and {} may be the same file now: copy it before you delete one", to.path, new.path);
        } else {
            let _ = self.fs_on(new).and_then(|mut fs| fs.remove(&new.path));
        }
    }

    fn swap_in(&mut self, new: &Spot, to: &Spot, taken: bool) -> Result<()> {
        if !taken {
            let done = self.rename_on(new, to);
            if done.is_err() {
                self.drop_copy(new, to);
            }
            return done;
        }
        // nothing has the name of the copy yet: until its own rename is tried it can go
        let moved = self.spare_name(to).and_then(|old| self.rename_on(to, &old).map(|()| old));
        let old = match moved {
            Ok(old) => old,
            Err(e) => {
                let _ = self.fs_on(new).and_then(|mut fs| fs.remove(&new.path));
                return Err(e);
            }
        };
        if let Err(e) = self.rename_on(new, to) {
            self.drop_copy(new, to);
            if self.rename_on(&old, to).is_err() {
                println!("the file that was {} is now called {}", to.path, old.path);
            }
            return Err(e);
        }
        if self.fs_on(&old)?.remove(&old.path).is_err() {
            println!("the replaced file is still there as {}", old.path);
        }
        Ok(())
    }

    fn rename_on(&mut self, from: &Spot, to: &Spot) -> Result<()> {
        if self.fs_on(from)?.rename(&from.path, &to.path)? { Ok(()) } else { Err("cannot rename on this volume") }
    }

    /// A name in the folder of `spot` that nothing has yet (8.3, so that every file system takes it).
    fn spare_name(&mut self, spot: &Spot) -> Result<Spot> {
        let folder = spot.path.rsplit_once('/').map_or("", |(folder, _)| folder);
        for n in 0..1000 {
            let spare = Spot { id: spot.id.clone(), path: format!("{folder}/DERPC{n:03}.TMP") };
            if !self.has(&spare) {
                return Ok(spare);
            }
        }
        Err("no free name for the copy (DERPC*.TMP)")
    }

    fn in_pieces(&mut self, a: &Spot, b: &Spot, size: u64) -> Result<bool> {
        Ok(size > CHUNK as u64 && self.fs_on(a)?.ranges() && self.fs_on(b)?.ranges())
    }

    /// Checks that everything in `from` (a file or a folder) is in `to` with the same content.
    pub(super) fn compare(&mut self, from: &Spot, to: &Spot, depth: u32) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err(TOO_DEEP);
        }
        if self.is_folder(from) {
            if !self.is_folder(to) {
                return Err(DIFFERS);
            }
            for entry in real(self.list_spot(from)?) {
                self.compare(&from.child(&entry.name), &to.child(&entry.name), depth + 1)?;
            }
            return Ok(());
        }
        let from = self.resolve(from)?;
        let size = self.fs_on(&from)?.stat(&from.path)?.size;
        if !self.in_pieces(&from, to, size)? {
            let data = self.fs_on(&from)?.read_file(&from.path)?;
            let copy = self.fs_on(to)?.read_file(&to.path)?;
            return if data == copy { Ok(()) } else { Err(DIFFERS) };
        }
        if self.fs_on(to)?.stat(&to.path)?.size != size {
            return Err(DIFFERS);
        }
        let (mut a, mut b) = (alloc::vec![0u8; CHUNK], alloc::vec![0u8; CHUNK]);
        let mut at = 0;
        while at < size {
            let n = self.fs_on(&from)?.read_at(&from.path, at, &mut a)?;
            if n == 0 || !self.fill(to, at, &mut b[..n])? || a[..n] != b[..n] {
                return Err(DIFFERS);
            }
            at += n as u64;
        }
        Ok(())
    }

    /// Reads exactly `out.len()` bytes; false if the file ends before.
    fn fill(&mut self, spot: &Spot, at: u64, out: &mut [u8]) -> Result<bool> {
        let mut done = 0;
        while done < out.len() {
            match self.fs_on(spot)?.read_at(&spot.path, at + done as u64, &mut out[done..])? {
                0 => return Ok(false),
                n => done += n,
            }
        }
        Ok(true)
    }
}
