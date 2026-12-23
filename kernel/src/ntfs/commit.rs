//! The write story of metadata changes. Nothing is journaled: $LogFile is neither written nor replayed (a volume
//! whose log is not clean is not written at all). Instead every change of more than file content runs with the
//! volume's dirty flag set and writes in an order where a break leaks space or leaves a stale index entry, never a
//! cluster used twice: allocation bitmaps first, then file records, then directory indexes (removal the other way
//! round). After a break the flag stays, nothing more is written, and `chkdsk /f` repairs the indexes and bitmaps
//! from the file records.

use super::*;

impl Ntfs {
    /// Runs `writes` with the dirty flag of the volume set. If they break off, the flag stays and this mount writes
    /// nothing more.
    pub(super) fn marked_dirty(&mut self, writes: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        let done = self.set_dirty(true).and_then(|()| writes(self)).and_then(|()| self.set_dirty(false));
        if done.is_err() {
            self.writable = false;
        }
        done
    }

    /// The planned writes, in their order, as one marked change.
    pub(super) fn commit(&mut self, updates: Vec<Update>) -> Result<()> {
        self.marked_dirty(|fs| fs.apply(updates))
    }

    /// Writes each update and flushes, so that the order holds on the disk too.
    pub(super) fn apply(&mut self, updates: Vec<Update>) -> Result<()> {
        for update in updates {
            self.write_runs(&update.runs, update.offset, &update.data)?;
            self.volume.flush()?;
        }
        Ok(())
    }

    pub(super) fn record_update(&self, number: u64, data: Vec<u8>) -> Update {
        Update { runs: self.mft.clone(), offset: number * self.record_size as u64, data, protect: false }
    }

    /// The write of a file record that $MFTMirr holds a copy of.
    pub(super) fn mirrored_updates(&self, number: u64, data: Vec<u8>) -> Result<Vec<Update>> {
        let offset = number * self.record_size as u64;
        let mirror = self.attr(1, AT_DATA, "")?.filter(|a| !a.resident && a.size >= offset + self.record_size as u64);
        let mut updates = alloc::vec![self.record_update(number, data.clone())];
        if let Some(mirror) = mirror {
            updates.push(Update { runs: mirror.runs, offset, data, protect: false });
        }
        Ok(updates)
    }

    /// The dirty bit of $Volume (record 3), also in its copy in $MFTMirr.
    fn set_dirty(&mut self, dirty: bool) -> Result<()> {
        let mut record = self.record(3)?;
        let a = find_in_record(&record, AT_VOLUME_INFO, "", None).filter(|a| a[8] == 0).ok_or(DAMAGED)?;
        let at = a.as_ptr() as usize - record.as_ptr() as usize + le(a, 0x14, 2)? as usize + 10;
        let flags = record.get_mut(at).ok_or(DAMAGED)?;
        *flags = *flags & !1 | dirty as u8;
        protect(&mut record)?;
        let updates = self.mirrored_updates(3, record)?;
        self.apply(updates)
    }
}
