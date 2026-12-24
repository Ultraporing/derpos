//! The records of the catalog tree as they are written: files, folders and the thread records that lead from an
//! id back to its parent and name. Plus the counters of the volume header that go with them.

use super::node::{Key, Tree, Which, data_at, key_name};
use super::txn::now;
use super::{BAD, Hfs, be16, be32};
use crate::block::Result;
use alloc::vec::Vec;

pub(super) const FOLDER: u16 = 1;
pub(super) const FILE: u16 = 2;
const FOLDER_THREAD: u16 = 3;
const FILE_THREAD: u16 = 4;

/// Record flags.
pub(super) const THREAD_EXISTS: u16 = 0x0002;
pub(super) const HAS_FOLDER_COUNT: u16 = 0x0010;

/// Offsets in the volume header.
pub(super) const FILE_COUNT: usize = 32;
pub(super) const FOLDER_COUNT: usize = 36;
const NEXT_ID: usize = 64;
const ENCODINGS: usize = 79;
const IDS_REUSED: u32 = 0x1000;

fn key(parent: u32, name: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + 2 * name.len());
    out.extend_from_slice(&(6 + 2 * name.len() as u16).to_be_bytes());
    out.extend_from_slice(&parent.to_be_bytes());
    out.extend_from_slice(&(name.len() as u16).to_be_bytes());
    name.iter().for_each(|u| out.extend_from_slice(&u.to_be_bytes()));
    out
}

/// A whole record: the key of (parent, name), then `data`.
pub(super) fn record(parent: u32, name: &[u16], data: &[u8]) -> Vec<u8> {
    let mut out = key(parent, name);
    out.extend_from_slice(data);
    out
}

/// The data of a new file or folder with `id`, owned as its parent folder is.
pub(super) fn new_data(kind: u16, id: u32, owner: &[u8], flags: u16) -> Vec<u8> {
    let mut data = alloc::vec![0u8; if kind == FILE { 248 } else { 88 }];
    data[0..2].copy_from_slice(&kind.to_be_bytes());
    data[2..4].copy_from_slice(&flags.to_be_bytes());
    data[8..12].copy_from_slice(&id.to_be_bytes());
    let time = now().to_be_bytes();
    for at in [12, 16, 20, 24] {
        data[at..at + 4].copy_from_slice(&time);
    }
    data[32..40].copy_from_slice(owner);
    let mode: u16 = if kind == FILE { 0o100644 } else { 0o40755 };
    data[42..44].copy_from_slice(&mode.to_be_bytes());
    data
}

/// Sets the change times of a record.
pub(super) fn touch(data: &mut [u8], content: bool) {
    let time = now().to_be_bytes();
    if content {
        data[16..20].copy_from_slice(&time);
    }
    data[20..24].copy_from_slice(&time);
}

impl Hfs {
    pub(super) fn catalog_tree(&self) -> Result<Tree> {
        self.open_tree(Which::Catalog, self.catalog.clone())
    }

    /// The thread record of an id: its parent folder and name.
    pub(super) fn thread(&self, tree: &Tree, id: u32) -> Result<Option<(u32, Vec<u16>)>> {
        let Some(found) = self.get(tree, &Key::Catalog(id, &[]))? else { return Ok(None) };
        let data = found.get(data_at(&found)?..).ok_or(BAD)?;
        if !matches!(be16(data, 0)?, FOLDER_THREAD | FILE_THREAD) {
            return Err(BAD);
        }
        // the data of a thread is laid out like a key: parent and name after two bytes of type and two reserved
        Ok(Some((be32(data, 4)?, key_name(data.get(2..).ok_or(BAD)?)?)))
    }

    pub(super) fn add_thread(
        &mut self,
        tree: &mut Tree,
        folder: bool,
        id: u32,
        parent: u32,
        name: &[u16],
    ) -> Result<()> {
        let mut data = alloc::vec![0u8; 8];
        data[1] = if folder { FOLDER_THREAD as u8 } else { FILE_THREAD as u8 };
        data[4..8].copy_from_slice(&parent.to_be_bytes());
        data.extend_from_slice(&(name.len() as u16).to_be_bytes());
        name.iter().for_each(|u| data.extend_from_slice(&u.to_be_bytes()));
        self.insert(tree, record(id, &[], &data))
    }

    /// Changes the data of the record at (parent, name) without changing its length.
    pub(super) fn update(
        &mut self,
        tree: &mut Tree,
        parent: u32,
        name: &[u16],
        change: impl FnOnce(&mut [u8]) -> Result<()>,
    ) -> Result<()> {
        let wanted = Key::Catalog(parent, name);
        let mut found = self.get(tree, &wanted)?.ok_or(BAD)?;
        let at = data_at(&found)?;
        let data = found.get_mut(at..).filter(|d| d.len() >= 88).ok_or(BAD)?;
        change(data)?;
        self.replace(tree, &wanted, found)
    }

    /// A folder gained or lost `entries` items, `folders` of them folders.
    pub(super) fn count_in(&mut self, tree: &mut Tree, folder: u32, entries: i64, folders: i64) -> Result<()> {
        let (parent, name) = self.thread(tree, folder)?.ok_or("damaged HFS+: a folder without a thread record")?;
        self.update(tree, parent, &name, |data| {
            if be16(data, 0)? != FOLDER || be32(data, 8)? != folder {
                return Err(BAD);
            }
            let valence = i64::from(be32(data, 4)?) + entries;
            data[4..8].copy_from_slice(&u32::try_from(valence).map_err(|_| BAD)?.to_be_bytes());
            if be16(data, 2)? & HAS_FOLDER_COUNT != 0 {
                let count = i64::from(be32(data, 84)?) + folders;
                data[84..88].copy_from_slice(&u32::try_from(count).map_err(|_| BAD)?.to_be_bytes());
            }
            touch(data, true);
            Ok(())
        })
    }

    pub(super) fn count_volume(&mut self, at: usize, change: i64) -> Result<()> {
        let count = i64::from(be32(&self.header, at)?) + change;
        let count = u32::try_from(count).map_err(|_| "damaged HFS+: file or folder count")?;
        self.header[at..at + 4].copy_from_slice(&count.to_be_bytes());
        Ok(())
    }

    /// The id for a new file or folder.
    pub(super) fn new_id(&mut self, tree: &Tree) -> Result<u32> {
        let id = be32(&self.header, NEXT_ID)?;
        if be32(&self.header, 4)? & IDS_REUSED != 0 || !(16..0xFFFF_FF00).contains(&id) {
            return Err("HFS+: no more file ids (check the volume with macOS)");
        }
        if self.thread(tree, id)?.is_some() {
            return Err("damaged HFS+: the next file id is taken");
        }
        self.header[NEXT_ID..NEXT_ID + 4].copy_from_slice(&(id + 1).to_be_bytes());
        self.header[ENCODINGS] |= 1; // names are recorded with the MacRoman text encoding
        Ok(id)
    }
}
