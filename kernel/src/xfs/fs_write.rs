//! The changing half of the `FileSystem` interface: paths become inode numbers and names, and each change is one
//! transaction.

use super::write::{Txn, names::Place};
use super::{TYPE_DIR, TYPE_FILE, TYPE_MASK, Xfs, log};
use crate::block::Result;

/// The biggest piece one call writes.
const MAX_WRITE: usize = 64 * 1024 * 1024;

impl Xfs {
    /// The position the next log record goes to; an error if the log holds changes.
    pub(super) fn log_head(&self, start: u64, blocks: u64) -> Result<log::Head> {
        let base = self.block_offset(start)?;
        let read = |i: u64| {
            let mut block = [0u8; 512];
            self.read_raw(base + i * 512, &mut block).ok().map(|()| block)
        };
        log::head(blocks.saturating_mul(self.block_size) / 512, read)
            .flatten()
            .ok_or("the log holds changes that are not written yet (unmount it cleanly in Linux, or no -w)")
    }

    /// Runs one change as a transaction. After a failure that may have left something half written, the volume is not
    /// written any more; its log is replayed by Linux.
    pub(super) fn change(&mut self, make: impl FnOnce(&mut Txn) -> Result<()>) -> Result<()> {
        self.last = None;
        let Some(geo) = &self.geo else { return Err("read-only filesystem") };
        let mut head = match self.head {
            Some((head, writes)) if writes == self.volume.writes() => head,
            _ => self.log_head(geo.log_start, geo.log_blocks as u64)?,
        };
        let mut txn = Txn::new(self, geo);
        make(&mut txn)?;
        let before = self.volume.writes();
        let done = txn.commit(&mut head);
        match done {
            Ok(()) => self.head = Some((head, self.volume.writes())),
            Err(_) if self.volume.writes() != before => self.geo = None,
            Err(_) => {}
        }
        done
    }

    /// The folder a path's last name lies in, and that name.
    fn place<'a>(&self, path: &'a str) -> Result<Place<'a>> {
        let (parent, name) = path.trim_end_matches('/').rsplit_once('/').ok_or("XFS: no such path")?;
        if name.is_empty() || name == "." || name == ".." || name.len() > 255 || name.contains('\0') {
            return Err("XFS: not a usable name");
        }
        let dir = self.lookup(parent)?;
        if dir.mode & TYPE_MASK != TYPE_DIR {
            return Err("not a directory");
        }
        Ok(Place { dir: dir.number, name: name.as_bytes() })
    }

    /// The number of the regular file at `path`, or where to make it.
    fn target<'a>(&self, path: &'a str) -> Result<(Option<u64>, Place<'a>)> {
        let place = self.place(path)?;
        match self.lookup(path) {
            Ok(inode) if inode.mode & TYPE_MASK == TYPE_FILE => Ok((Some(inode.number), place)),
            Ok(_) => Err("not a regular file"),
            Err("not found") => Ok((None, place)),
            Err(e) => Err(e),
        }
    }

    pub(super) fn replace_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        if data.len() > MAX_WRITE {
            return Err("file too big for DerpOS (64 MiB)");
        }
        let (existing, place) = self.target(path)?;
        self.change(|txn| {
            let number = match existing {
                Some(number) => number,
                None => txn.create(&place, false)?,
            };
            txn.write(number, 0, data, Some(data.len() as u64), true)
        })
    }

    pub(super) fn write_piece(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<()> {
        if data.len() > MAX_WRITE {
            return Err("file too large");
        }
        let (Some(number), _) = self.target(path)? else { return Err("not found") };
        self.change(|txn| txn.write(number, offset, data, None, false))
    }

    pub(super) fn resize(&mut self, path: &str, length: u64) -> Result<()> {
        let inode = self.lookup(path)?;
        if inode.mode & TYPE_MASK != TYPE_FILE {
            return Err("not a regular file");
        }
        if self.geo.is_none() {
            return Err("read-only filesystem");
        }
        if inode.size == length {
            return Ok(());
        }
        self.change(|txn| txn.write(inode.number, 0, &[], Some(length), false))
    }

    pub(super) fn make_folder(&mut self, path: &str) -> Result<()> {
        let place = self.place(path)?;
        self.change(|txn| txn.create(&place, true).map(|_| ()))
    }

    pub(super) fn remove_name(&mut self, path: &str) -> Result<()> {
        let place = self.place(path)?;
        self.change(|txn| txn.unlink(&place))
    }

    pub(super) fn move_name(&mut self, from: &str, to: &str) -> Result<()> {
        if from == to {
            return self.lookup(from).map(|_| ());
        }
        if to.strip_prefix(from.trim_end_matches('/')).is_some_and(|rest| rest.starts_with('/')) {
            return Err("a folder cannot be moved into itself");
        }
        let (old, new) = (self.place(from)?, self.place(to)?);
        self.change(|txn| txn.rename(&old, &new))
    }
}

impl Xfs {
    /// Checks what writing needs: known features, a superblock that fits the volume, and a clean log. Writing under a
    /// log that is replayed later would be undone, or worse.
    pub(super) fn open_for_writing(&mut self, first_sector: &[u8]) -> Result<()> {
        let geo = super::write::geometry(first_sector)?;
        let in_group = geo.log_start & ((1 << self.ag_blk_log) - 1);
        if in_group + geo.log_blocks as u64 > self.ag_blocks {
            return Err("damaged XFS: the log leaves its allocation group");
        }
        let mut sb = alloc::vec![0u8; geo.sector];
        self.read_raw(0, &mut sb)?;
        super::write::verify(&sb, 224)?;
        let size = super::be64(&sb, 8)?.checked_mul(self.block_size);
        if size.is_none_or(|bytes| bytes / 512 > self.volume.sectors) {
            return Err("damaged XFS: larger than its partition");
        }
        self.head = Some((self.log_head(geo.log_start, geo.log_blocks as u64)?, self.volume.writes()));
        self.geo = Some(geo);
        Ok(())
    }
}
