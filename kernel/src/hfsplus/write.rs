//! Creating, replacing, removing and renaming. Each function plans one change (txn.rs) and returns the blocks that
//! become free with it. Refused: compressed files, hard links, locked and immutable items, the folders HFS+ keeps
//! for itself, and removing anything with extended attributes.

use super::catalog::{FILE, FILE_COUNT, FOLDER, FOLDER_COUNT, HAS_FOLDER_COUNT, THREAD_EXISTS};
use super::catalog::{new_data, record, touch};
use super::data::{DATA, RESOURCE};
use super::name;
use super::node::{Key, Tree, Which, data_at};
use super::{BAD, Fork, Found, Hfs, ROOT, be16, be32};
use crate::block::Result;
use crate::fs::Walk;
use alloc::collections::BTreeSet;
use alloc::vec::Vec;

type Freed = Result<Vec<(u32, u32)>>;

const LOCKED: u16 = 0x0001;
const HAS_ATTRIBUTES: u16 = 0x0004;
const LINK_CHAIN: u16 = 0x0020;
const MODE_TYPE: u16 = 0xF000;

/// The folders of hard links and their contents, and (in the root folder) the files that are the journal.
fn private(parent: u32, name: &[u16]) -> bool {
    let named = |text: &str| name.iter().copied().eq(text.encode_utf16());
    name.first() == Some(&0)
        || named(".HFS+ Private Directory Data\r")
        || parent == ROOT && (named(".journal") || named(".journal_info_block"))
}

/// May this item (the data of its record) be changed at all?
fn changeable(parent: u32, found: &Found) -> Result<()> {
    let data = &found.data;
    let flags = be16(data, 2)?;
    // SF_IMMUTABLE and SF_APPEND in the admin flags, UF_IMMUTABLE and UF_APPEND in the owner flags
    if private(parent, &found.name) {
        return Err("HFS+: a folder of the file system itself");
    }
    if flags & LOCKED != 0 && be16(data, 0)? == FILE || data[40] & 0x06 != 0 || data[41] & 0x06 != 0 {
        return Err("HFS+: the item is locked or immutable");
    }
    if be16(data, 0)? == FILE {
        let finder = data.get(48..56).ok_or(BAD)?;
        if flags & LINK_CHAIN != 0 || finder == b"hlnkhfs+" || finder == b"fdrpMACS" {
            return Err("HFS+: hard links are not supported for writing");
        }
        if data[41] & 0x20 != 0 {
            return Err("HFS+: compressed (decmpfs) files are not supported for writing");
        }
    }
    Ok(())
}

impl Hfs {
    /// Walks to the folder an item of `path` lies in: its id, the ids on the way and the item's name.
    fn parent_of<'a>(&self, path: &'a str) -> Result<(u32, Vec<u32>, &'a str)> {
        let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let last = parts.pop().ok_or("the root folder cannot be changed")?;
        let mut folder = ROOT;
        let mut ids = alloc::vec![ROOT];
        let mut walk = Walk::new(u64::from(ROOT));
        for part in parts {
            let found = self.child(folder, part)?.ok_or("not found")?;
            if be16(&found.data, 0)? != FOLDER {
                return Err("not a directory");
            }
            changeable(folder, &found)?;
            folder = be32(&found.data, 8)?;
            walk.enter(u64::from(folder))?;
            ids.push(folder);
        }
        Ok((folder, ids, last))
    }

    /// Does the attributes tree hold anything of this id? (The record flag is not trusted alone.)
    fn has_attributes(&self, found: &Found) -> Result<bool> {
        if be16(&found.data, 2)? & HAS_ATTRIBUTES != 0 {
            return Ok(true);
        }
        let fork = Fork::read(&self.header, 352)?;
        if fork.blocks == 0 {
            return Ok(false);
        }
        let extents = self.extents_tree()?;
        let tree = self.open_tree(Which::Attributes, self.complete(&fork, 8, DATA, &extents)?)?;
        let head = self.head(&tree)?;
        let id = be32(&found.data, 8)?;
        let (mut number, mut seen) = (head.first_leaf, BTreeSet::new());
        while number != 0 {
            if !seen.insert(number) {
                return Err(BAD);
            }
            let node = self.load(&tree, number)?;
            for r in &node.records {
                if be32(r, 4)? == id {
                    return Ok(true);
                }
            }
            number = node.next;
        }
        Ok(false)
    }

    /// The owner of a folder, for what is made in it (and the check that things may be made there).
    fn owner_of(&self, tree: &Tree, folder: u32) -> Result<Vec<u8>> {
        let (parent, name) = self.thread(tree, folder)?.ok_or("damaged HFS+: a folder without a thread record")?;
        let found = self.get(tree, &Key::Catalog(parent, &name))?.ok_or(BAD)?;
        let data = found.get(data_at(&found)?..).filter(|d| d.len() >= 88).ok_or(BAD)?;
        if data[40] & 0x06 != 0 || data[41] & 0x06 != 0 {
            return Err("HFS+: the folder is locked or immutable");
        }
        Ok(data[32..40].to_vec())
    }

    fn create(&mut self, parent: u32, leaf: &str, content: Option<&[u8]>) -> Result<()> {
        let units = name::new_name(leaf)?;
        let folder = content.is_none();
        let mut tree = self.catalog_tree()?;
        let owner = self.owner_of(&tree, parent)?;
        let id = self.new_id(&tree)?;
        let data = match content {
            Some(content) => {
                let mut data = new_data(FILE, id, &owner, THREAD_EXISTS);
                self.store_data(DATA, id, content)?.write(&mut data[88..168]);
                data
            }
            None => {
                let hfsx = self.header[1] == b'X';
                new_data(FOLDER, id, &owner, if hfsx { HAS_FOLDER_COUNT } else { 0 })
            }
        };
        self.insert(&mut tree, record(parent, &units, &data))?;
        self.add_thread(&mut tree, folder, id, parent, &units)?;
        self.count_in(&mut tree, parent, 1, i64::from(folder))?;
        self.count_volume(if folder { FOLDER_COUNT } else { FILE_COUNT }, 1)
    }

    pub(super) fn plan_write(&mut self, path: &str, content: &[u8]) -> Freed {
        let (parent, _, leaf) = self.parent_of(path)?;
        let Some(found) = self.child(parent, leaf)? else {
            self.create(parent, leaf, Some(content))?;
            return Ok(Vec::new());
        };
        if be16(&found.data, 0)? != FILE {
            return Err("is a directory");
        }
        changeable(parent, &found)?;
        let mode = be16(&found.data, 42)? & MODE_TYPE;
        if mode != 0 && mode != 0x8000 {
            return Err("not a regular file");
        }
        let id = be32(&found.data, 8)?;
        let old = Fork::read(&found.data, 88)?;
        let freed = self.drop_fork(&old, id, DATA)?;
        let new = self.store_data(DATA, id, content)?;
        let mut tree = self.catalog_tree()?;
        self.update(&mut tree, parent, &found.name, |data| {
            new.write(data.get_mut(88..168).ok_or(BAD)?);
            touch(data, true);
            Ok(())
        })?;
        Ok(freed)
    }

    pub(super) fn plan_mkdir(&mut self, path: &str) -> Freed {
        let (parent, _, leaf) = self.parent_of(path)?;
        if self.child(parent, leaf)?.is_some() {
            return Err("already exists");
        }
        self.create(parent, leaf, None)?;
        Ok(Vec::new())
    }

    pub(super) fn plan_remove(&mut self, path: &str) -> Freed {
        let (parent, _, leaf) = self.parent_of(path)?;
        let found = self.child(parent, leaf)?.ok_or("not found")?;
        changeable(parent, &found)?;
        let folder = be16(&found.data, 0)? == FOLDER;
        let id = be32(&found.data, 8)?;
        if id < 16 {
            return Err(BAD);
        }
        if folder && (be32(&found.data, 4)? != 0 || !self.entries(id)?.is_empty()) {
            return Err("the folder is not empty");
        }
        if self.has_attributes(&found)? {
            return Err("HFS+: it has extended attributes, which DerpOS cannot remove");
        }
        let mut freed = Vec::new();
        if !folder {
            for (at, kind) in [(88, DATA), (168, RESOURCE)] {
                freed.extend(self.drop_fork(&Fork::read(&found.data, at)?, id, kind)?);
            }
        }
        let mut tree = self.catalog_tree()?;
        self.delete(&mut tree, &Key::Catalog(parent, &found.name))?;
        match self.thread(&tree, id)? {
            Some((above, name)) if above == parent && name == found.name => {
                self.delete(&mut tree, &Key::Catalog(id, &[]))?;
            }
            None if !folder => {}
            _ => return Err("damaged HFS+: thread record"),
        }
        self.count_in(&mut tree, parent, -1, -i64::from(folder))?;
        self.count_volume(if folder { FOLDER_COUNT } else { FILE_COUNT }, -1)?;
        Ok(freed)
    }

    pub(super) fn plan_rename(&mut self, from: &str, to: &str) -> Freed {
        let (old_parent, _, old_leaf) = self.parent_of(from)?;
        let found = self.child(old_parent, old_leaf)?.ok_or("not found")?;
        changeable(old_parent, &found)?;
        let (parent, way, leaf) = self.parent_of(to)?;
        let folder = be16(&found.data, 0)? == FOLDER;
        let id = be32(&found.data, 8)?;
        if id < 16 {
            return Err(BAD);
        }
        if folder && way.contains(&id) {
            return Err("a folder cannot be moved into itself");
        }
        // the name as it is stored if it stays, so that moving never needs a name DerpOS could not create
        let same = name::show(&found.name) == leaf || name::decompose(leaf) == found.name;
        let units = if same { found.name.clone() } else { name::new_name(leaf)? };
        if let Some(there) = self.child(parent, leaf)?
            && be32(&there.data, 8)? != id
        {
            return Err("already exists");
        }
        if parent == old_parent && units == found.name {
            return Ok(Vec::new());
        }
        let mut tree = self.catalog_tree()?;
        self.owner_of(&tree, parent)?;
        let had_thread = match self.thread(&tree, id)? {
            Some((above, name)) if above == old_parent && name == found.name => true,
            None if !folder => false,
            _ => return Err("damaged HFS+: thread record"),
        };
        self.delete(&mut tree, &Key::Catalog(old_parent, &found.name))?;
        if had_thread {
            self.delete(&mut tree, &Key::Catalog(id, &[]))?;
        }
        let mut data = found.data.clone();
        let flags = be16(&data, 2)? | if folder { 0 } else { THREAD_EXISTS };
        data[2..4].copy_from_slice(&flags.to_be_bytes());
        touch(&mut data, false);
        self.insert(&mut tree, record(parent, &units, &data))?;
        self.add_thread(&mut tree, folder, id, parent, &units)?;
        self.count_in(&mut tree, old_parent, -1, -i64::from(folder))?;
        self.count_in(&mut tree, parent, 1, i64::from(folder))?;
        Ok(Vec::new())
    }
}
