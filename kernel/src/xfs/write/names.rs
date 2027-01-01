//! Names: creating files and folders, removing them and giving them another name; and writing into files. Each
//! function is one transaction.

use super::Txn;
use super::dir::Directory;
use super::dirbuild::Entry;
use super::inode::{Dinode, LOCAL};
use super::parent::Link;
use crate::block::Result;
use crate::xfs::{TYPE_DIR, TYPE_FILE, TYPE_MASK};
use alloc::vec::Vec;

const FILE: u8 = 1;
const FOLDER: u8 = 2;
const MAX_LINKS: u32 = 0x7FFF_FFFF;

/// The folder a change happens in, and the name in it.
pub struct Place<'a> {
    pub dir: u64,
    pub name: &'a [u8],
}

/// A folder read for a change.
struct Folder {
    inode: Dinode,
    list: Directory,
}

impl Txn<'_> {
    fn folder(&self, number: u64) -> Result<Folder> {
        let inode = self.dinode(number)?;
        inode.changeable()?;
        let list = self.read_directory(&inode)?;
        Ok(Folder { inode, list })
    }

    fn put_folder(&mut self, mut folder: Folder) -> Result<()> {
        self.store_directory(&mut folder.inode, &folder.list)?;
        self.put_inode(folder.inode)
    }

    /// Adds or takes away the link a folder has to its parent.
    fn count_link(folder: &mut Folder, change: i32) -> Result<()> {
        let links = folder.inode.links().checked_add_signed(change).filter(|&n| n <= MAX_LINKS);
        folder.inode.set_links(links.ok_or("XFS: too many folders in one folder")?);
        Ok(())
    }

    /// A new, empty file or folder; returns its inode number.
    pub fn create(&mut self, place: &Place, folder: bool) -> Result<u64> {
        let mut parent = self.folder(place.dir)?;
        if parent.list.find(place.name).is_some() {
            return Err("that name is taken");
        }
        let number = self.alloc_inode(place.dir)?;
        let group = parent.inode.mode() & 0o2000;
        let mode = if folder { TYPE_DIR | 0o755 | group } else { TYPE_FILE | 0o644 };
        let mut inode = self.new_inode(number, mode, &parent.inode)?;
        if group != 0 {
            inode.raw[12..16].copy_from_slice(&parent.inode.raw[12..16]);
        }
        self.relink(&mut inode, None, Some(Link { folder: &parent.inode, name: place.name }))?;
        if folder {
            inode.set_links(2);
            let empty = Directory { parent: place.dir, entries: Vec::new() };
            inode.set_local(&[])?;
            self.store_directory(&mut inode, &empty)?;
            Self::count_link(&mut parent, 1)?;
        }
        self.put_inode(inode)?;
        let ftype = if folder { FOLDER } else { FILE };
        let name = crate::mem::copy(place.name)?;
        crate::fs::push_entry(&mut parent.list.entries, Entry { name, inode: number, ftype })?;
        self.put_folder(parent)?;
        Ok(number)
    }

    /// Removes a file, a link or an empty folder.
    pub fn unlink(&mut self, place: &Place) -> Result<()> {
        let mut parent = self.folder(place.dir)?;
        let at = parent.list.find(place.name).ok_or("not found")?;
        let number = parent.list.entries.remove(at).inode;
        let mut inode = self.dinode(number)?;
        inode.changeable()?;
        if inode.is_dir() {
            if !self.read_directory(&inode)?.entries.is_empty() {
                return Err("the folder is not empty");
            }
            Self::count_link(&mut parent, -1)?;
        } else if inode.links() > 1 {
            self.relink(&mut inode, Some(Link { folder: &parent.inode, name: place.name }), None)?;
            inode.set_links(inode.links() - 1);
            inode.touch(false);
            self.put_inode(inode)?;
            return self.put_folder(parent);
        }
        // devices and pipes have no blocks; a short link lies in the inode
        if !matches!(inode.format(), 0 | LOCAL) {
            let (extents, tree) = self.data_extents(&inode)?;
            self.free_extents(number, &extents, 0)?;
            self.free_tree_blocks(number, &tree)?;
        }
        self.free_attributes(&inode)?;
        self.drop_inode(inode)?;
        self.put_folder(parent)
    }

    /// Gives `from` the free name `to`, in the same or another folder.
    pub fn rename(&mut self, from: &Place, to: &Place) -> Result<()> {
        let mut old = self.folder(from.dir)?;
        let at = old.list.find(from.name).ok_or("not found")?;
        let number = old.list.entries[at].inode;
        let mut inode = self.dinode(number)?;
        inode.changeable()?;
        if from.dir == to.dir {
            if old.list.find(to.name).is_some() {
                return Err("that name is taken");
            }
            old.list.entries[at].name = to.name.to_vec();
            let was = Link { folder: &old.inode, name: from.name };
            self.relink(&mut inode, Some(was), Some(Link { folder: &old.inode, name: to.name }))?;
            inode.touch(false);
            self.put_inode(inode)?;
            return self.put_folder(old);
        }
        let mut new = self.folder(to.dir)?;
        if new.list.find(to.name).is_some() {
            return Err("that name is taken");
        }
        let mut entry = old.list.entries.remove(at);
        entry.name = to.name.to_vec();
        crate::fs::push_entry(&mut new.list.entries, entry)?;
        let was = Link { folder: &old.inode, name: from.name };
        self.relink(&mut inode, Some(was), Some(Link { folder: &new.inode, name: to.name }))?;
        if inode.is_dir() {
            let mut list = self.read_directory(&inode)?;
            list.parent = to.dir;
            self.store_directory(&mut inode, &list)?;
            Self::count_link(&mut old, -1)?;
            Self::count_link(&mut new, 1)?;
        } else {
            inode.touch(false);
        }
        self.put_inode(inode)?;
        self.put_folder(old)?;
        self.put_folder(new)
    }

    /// Writes into a regular file. `new_size`: the size afterwards (`None`: what the data reaches, at least as now).
    pub fn write(&mut self, number: u64, offset: u64, data: &[u8], new_size: Option<u64>, replace: bool) -> Result<()> {
        let mut inode = self.dinode(number)?;
        if inode.mode() & TYPE_MASK != TYPE_FILE {
            return Err("not a regular file");
        }
        inode.changeable()?;
        if inode.format() == LOCAL || inode.format() == 0 {
            return Err("XFS: this kind of file cannot be changed");
        }
        let end = offset.checked_add(data.len() as u64).ok_or("file too large")?;
        let size = new_size.unwrap_or(end.max(inode.size()));
        self.change_data(&mut inode, offset, data, size, replace)?;
        self.put_inode(inode)
    }
}
