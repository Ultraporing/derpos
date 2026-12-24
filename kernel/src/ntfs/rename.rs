//! Renaming and moving: the file keeps its record and clusters; its $FILE_NAME and the directory entries change.
//!
//! The new entry is written first, then the record, then the old entries are removed. An interrupted rename leaves
//! two entries for one file (chkdsk drops the stale one), never none. The volume is marked dirty meanwhile, so that
//! nothing writes to it before chkdsk after such a break.

use super::*;
use core::cmp::Ordering;
use entries::Change;
use index::Tree;

const DOS: u8 = 2;
const UNUSUAL: &str = "NTFS: this file cannot be renamed yet (hard links or a large record)";

struct Name {
    namespace: u8,
    units: Vec<u16>,
}

impl Ntfs {
    /// Ok(false): the record has no room for the new name, but the old name can be
    /// removed, so the caller copies. What cannot be removed is an error: copy and remove would leave two files.
    pub(super) fn rename_file(&mut self, from: &str, to: &str) -> Result<bool> {
        if !self.writable {
            return Err("read-only filesystem");
        }
        let (number, record) = self.lookup(from)?;
        if number < 24 {
            return Err("NTFS: this file cannot be renamed");
        }
        if find_in_record(&record, AT_ATTRIBUTE_LIST, "", None).is_some() {
            return Err(UNUSUAL);
        }
        let (parent, names) = Self::file_names(&record)?;
        let pair =
            names.len() == 2 && names.iter().any(|n| n.namespace == 1) && names.iter().any(|n| n.namespace == DOS);
        if names.len() != 1 && !pair {
            return Err(UNUSUAL);
        }
        let long = names.iter().find(|n| n.namespace != DOS).ok_or(DAMAGED)?.units.clone();

        let (target, name) = to.rsplit_once('/').ok_or(BAD_NAME)?;
        let wide = valid_name(name)?;
        let (target_number, trecord) = self.lookup(target)?;
        if le(&trecord, 0x16, 2)? & REC_IS_DIR == 0 {
            return Err("not a directory");
        }
        let source_number = parent & REF_MASK;
        let drecord = self.entry_record(parent)?;
        let mirrored = (self.cluster / self.record_size as u64).max(4);
        if [(source_number, &drecord), (target_number, &trecord)]
            .iter()
            .any(|(n, r)| *n < mirrored || find_in_record(r, AT_ATTRIBUTE_LIST, "", None).is_some())
        {
            return Err(UNUSUAL);
        }
        if le(&record, 0x16, 2)? & REC_IS_DIR != 0 {
            // no folder of the new path may be the one that moves
            let mut above = String::new();
            for part in target.split('/').filter(|p| !p.is_empty()) {
                above.push('/');
                above.push_str(part);
                if self.lookup(&above)?.0 == number {
                    return Err("cannot move a folder into itself");
                }
            }
        }
        let same = source_number == target_number;
        let upcase = self.upcase()?;
        match self.lookup(to) {
            Ok((n, _)) if n == number && same && collate(&wide, &long, &upcase) == Ordering::Equal => {
                if wide != long {
                    self.respell(number, &record, source_number, drecord, &long, &wide)?;
                }
                return Ok(true);
            }
            Ok(_) => return Err("that name is taken"),
            Err("not found") => {}
            Err(e) => return Err(e),
        }

        // everything is prepared and checked before the first write
        let all: Vec<&[u16]> = names.iter().map(|n| &n.units[..]).collect();
        let dry = self.change_entries(source_number, drecord.clone(), number, &all, Change::Find)?;
        if dry.found != names.len() {
            return Err("damaged NTFS directory index");
        }
        let mut key = dry.key.ok_or(DAMAGED)?;
        key.truncate(0x42);
        let parent_sequence = le(&trecord, 0x10, 2)? as u16;
        key[0..6].copy_from_slice(&target_number.to_le_bytes()[..6]);
        key[6..8].copy_from_slice(&parent_sequence.to_le_bytes());
        key[0x40] = wide.len() as u8;
        key[0x41] = 0; // POSIX namespace: any name
        key.extend(wide.iter().flat_map(|u| u.to_le_bytes()));

        let mut entry = alloc::vec![0; align8(16 + key.len())];
        entry[0..6].copy_from_slice(&number.to_le_bytes()[..6]);
        entry[6..8].copy_from_slice(&(le(&record, 0x10, 2)? as u16).to_le_bytes());
        let length = entry.len() as u16;
        entry[8..10].copy_from_slice(&length.to_le_bytes());
        entry[10..12].copy_from_slice(&(key.len() as u16).to_le_bytes());
        entry[16..16 + key.len()].copy_from_slice(&key);
        let mut tree = Tree::open(self, target_number, &trecord, &upcase, &[])?;
        tree.insert(&wide, entry)?;
        let inserts = tree.emit()?;
        // the old names must be removable, also from the tree as it will be then
        if !same {
            tree = Tree::open(self, source_number, &drecord, &upcase, &[])?;
        }
        for name in &all {
            tree.remove(name, number)?;
        }
        tree.emit()?;
        let Some(renamed) = self.renamed_record(&record, &key)? else {
            // copy and remove, if the old name can be removed (not a filled folder: one of its files might refuse)
            return match self.removal(from, false) {
                Ok(_) => Ok(false),
                Err(_) => Err("NTFS: no room in the file record for the new name"),
            };
        };

        self.marked_dirty(|fs| {
            fs.apply(inserts)?;
            fs.apply(alloc::vec![fs.record_update(number, renamed)])?;
            let drecord = fs.entry_record(parent)?;
            let mut tree = Tree::open(fs, source_number, &drecord, &upcase, &[])?;
            for name in &all {
                tree.remove(name, number)?;
            }
            let removal = tree.emit()?;
            fs.apply(removal)
        })?;
        Ok(true)
    }

    /// Only the case changes: the name is overwritten where it is.
    fn respell(
        &mut self,
        number: u64,
        record: &[u8],
        directory: u64,
        drecord: Vec<u8>,
        old: &[u16],
        new: &[u16],
    ) -> Result<()> {
        let changed = self.change_entries(directory, drecord, number, &[old], Change::Respell(new))?;
        if changed.found != 1 {
            return Err("damaged NTFS directory index");
        }
        let mut out = record.to_vec();
        let mut at = le(record, 0x14, 2)? as usize;
        while let Some(a) = attr_at(record, at) {
            if le(a, 0, 4)? as u32 == AT_FILE_NAME && a[8] == 0 {
                let value = at + le(a, 0x14, 2)? as usize;
                if le(a, le(a, 0x14, 2)? as usize + 0x41, 1)? as u8 != DOS {
                    for (i, unit) in new.iter().enumerate() {
                        let to = out.get_mut(value + 0x42 + 2 * i..value + 0x44 + 2 * i).ok_or(DAMAGED)?;
                        to.copy_from_slice(&unit.to_le_bytes());
                    }
                }
            }
            at += a.len();
        }
        protect(&mut out)?;
        let mut updates = alloc::vec![self.record_update(number, out)];
        updates.extend(changed.updates);
        self.commit(updates)
    }

    /// The parent reference and the names of a record.
    fn file_names(record: &[u8]) -> Result<(u64, Vec<Name>)> {
        let (mut at, mut parent, mut names) = (le(record, 0x14, 2)? as usize, None, Vec::new());
        while let Some(a) = attr_at(record, at) {
            if le(a, 0, 4)? as u32 == AT_FILE_NAME {
                if a[8] != 0 {
                    return Err(DAMAGED);
                }
                let value = get(a, le(a, 0x14, 2)? as usize, le(a, 0x10, 4)? as usize)?;
                let directory = le(value, 0, 8)?;
                if parent.is_some_and(|p| p != directory) {
                    return Err("NTFS: this file has names in several folders");
                }
                parent = Some(directory);
                let units = get(value, 0x42, le(value, 0x40, 1)? as usize * 2)?
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                names.push(Name { namespace: le(value, 0x41, 1)? as u8, units });
            }
            at += a.len();
        }
        Ok((parent.ok_or(DAMAGED)?, names))
    }

    /// The record with the one name `key` in place of its names; None: it does not fit.
    fn renamed_record(&self, record: &[u8], key: &[u8]) -> Result<Option<Vec<u8>>> {
        let first = le(record, 0x14, 2)? as usize;
        let mut out = get(record, 0, first)?.to_vec();
        let (mut at, mut placed) = (first, false);
        while let Some(a) = attr_at(record, at) {
            if le(a, 0, 4)? as u32 != AT_FILE_NAME {
                out.extend_from_slice(a);
            } else if !placed {
                out.extend_from_slice(&resident_attr(AT_FILE_NAME, le(a, 0x0E, 2)? as u16, key, true));
                placed = true;
            }
            at += a.len();
        }
        out.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]);
        let used = out.len();
        if used > le(record, 0x1C, 4)? as usize || used > self.record_size {
            return Ok(None);
        }
        out.resize(self.record_size, 0);
        out[0x12..0x14].copy_from_slice(&1u16.to_le_bytes());
        out[0x18..0x1C].copy_from_slice(&(used as u32).to_le_bytes());
        protect(&mut out)?;
        Ok(Some(out))
    }
}
