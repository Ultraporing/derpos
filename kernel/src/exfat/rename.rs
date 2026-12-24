//! Renaming and moving: the entry set gets another name or another directory, the clusters stay where they are.
//!
//! A set that keeps its size and lies in one sector is rewritten there (atomic). Otherwise the new set is written
//! first and the old one is deleted afterwards: an interrupted rename leaves both names (and the dirty flag), never
//! none.

use super::*;
use crate::fs::Walk;

impl ExFat {
    pub(super) fn rename_entry(&mut self, from: &str, to: &str) -> Result<()> {
        if from.split('/').all(str::is_empty) {
            return Err("cannot rename the root directory");
        }
        let (old_dir, old_leaf) = self.parent(from)?;
        let e = self.find(&old_dir, old_leaf).ok_or("not found")?;
        let (mut dir, leaf) = self.parent(to)?;
        if e.attributes & DIRECTORY != 0 {
            self.not_below(e.stream.first, to)?;
        }
        let same_dir = dir.clusters == old_dir.clusters;
        let old = &old_dir.data[e.slot * 32..(e.slot + e.count) * 32];
        let name = self.new_name(leaf)?;
        if let Some(found) = self.find(&dir, leaf) {
            if !(same_dir && found.slot == e.slot) {
                return Err("that name is taken");
            }
            if found.name == name {
                return Ok(());
            }
        }
        let set = self.renamed_set(old, &name)?;
        let one_sector = e.slot / 16 == (e.slot + e.count - 1) / 16;
        if same_dir && set.len() == old.len() && one_sector {
            self.begin()?;
            return self.put_entries(&old_dir.clusters, e.slot, &set);
        }
        let space = self.find_space(&dir, set.len() / 32)?;
        if space.grow as u64 > self.free as u64 {
            return Err("disk full");
        }
        let mut gone = old.to_vec();
        for entry in gone.chunks_exact_mut(32) {
            entry[0] &= 0x7F;
        }
        self.begin()?;
        if space.grow != 0 {
            self.grow_dir(&mut dir, space.grow)?;
        }
        self.put_entries(&dir.clusters, space.slot, &set)?;
        self.volume.flush()?;
        self.put_entries(&old_dir.clusters, e.slot, &gone)
    }

    /// `old` under another name: attributes, times, allocation and further secondary entries are kept.
    fn renamed_set(&self, old: &[u8], name: &[u16]) -> Result<Vec<u8>> {
        let old_names = (old.get(35).copied().ok_or("damaged directory")? as usize).div_ceil(15);
        let extra = old.get((2 + old_names) * 32..).ok_or("damaged directory")?;
        let mut set = self.new_set(name, 0);
        set.extend_from_slice(extra);
        let secondaries = u8::try_from(set.len() / 32 - 1).map_err(|_| "name too long for this entry")?;
        set[1] = secondaries;
        set[4..32].copy_from_slice(&old[4..32]);
        set[33] = old[33];
        set[40..64].copy_from_slice(&old[40..64]);
        let sum = set_checksum(&set);
        wr16(&mut set, 2, sum);
        Ok(set)
    }

    /// Refuses a folder (by its first cluster) as a part of its own new path.
    fn not_below(&mut self, first: u32, to: &str) -> Result<()> {
        let (parent, _) = to.rsplit_once('/').ok_or("invalid path")?;
        let mut dir = self.root_dir()?;
        let mut walk = Walk::new(dir.clusters.first().map_or(0, |&c| c as u64));
        for part in parent.split('/').filter(|p| !p.is_empty()) {
            let e = self.find(&dir, part).ok_or("not found")?;
            if e.stream.first == first {
                return Err("cannot move a folder into itself");
            }
            walk.enter(e.stream.first as u64)?;
            dir = self.open_dir(&dir, &e)?;
        }
        Ok(())
    }
}
