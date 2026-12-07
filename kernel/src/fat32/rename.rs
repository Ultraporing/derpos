//! Renaming: a new directory entry for the same clusters, then the old entry is removed.

use super::*;

impl Fat32 {
    pub(super) fn rename_entry(&mut self, from: &str, to: &str) -> Result<bool> {
        self.writable_check()?;
        let old = self.resolve(from)?;
        if old.dir == 0 {
            return Err("cannot rename the root directory");
        }
        let (dir, leaf) = self.parent(to)?;
        // a folder that moves to another folder needs its ".." changed: left to the caller's copy
        if old.attr & DIRECTORY != 0 && dir != old.dir {
            return Ok(false);
        }
        if self.find(dir, leaf)?.is_some() {
            return Err("that name is taken");
        }
        if plain_short(leaf).is_none() {
            check_long_name(leaf)?;
        }
        let was = self.dir_get(old.dir, old.index)?;
        self.add_entry(dir, leaf, old.attr, old.cluster, old.size)?;
        let new = self.find(dir, leaf)?.ok_or("the new name did not appear")?;
        // the file keeps its times
        let mut raw = self.dir_get(dir, new.index)?;
        raw[13..20].copy_from_slice(&was[13..20]);
        raw[22..26].copy_from_slice(&was[22..26]);
        self.dir_put(dir, new.index, &raw)?;
        for i in old.first_index..=old.index {
            let mut raw = self.dir_get(old.dir, i)?;
            raw[0] = 0xE5;
            self.dir_put(old.dir, i, &raw)?;
        }
        self.volume.flush()?;
        Ok(true)
    }
}
