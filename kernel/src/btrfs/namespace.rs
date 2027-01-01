//! Names: creating files and folders, removing them and giving them another name.

use super::txn::{insert, item, remove};
use super::*;

const INODE_REF: u8 = 12;
const INODE_EXTREF: u8 = 13;
const XATTR_ITEM: u8 = 24;
const FILE: u8 = 1;
const FOLDER: u8 = 2;
/// Inode numbers from here on are reserved for the file system itself.
const LAST_FREE: u64 = u64::MAX - 255;

fn name_hash(name: &[u8]) -> u64 {
    crate::crc32c::update(0xFFFF_FFFE, name) as u64
}

/// The entry of `name` within a directory item (several names may share a hash): where it starts and ends.
fn find_entry(data: &[u8], name: &[u8]) -> Result<Option<(usize, usize)>> {
    let mut at = 0;
    while at < data.len() {
        let (data_len, name_len) = (le16(data, at + 25)? as usize, le16(data, at + 27)? as usize);
        let end = at + 30 + name_len + data_len;
        if end > data.len() {
            return Err(BAD);
        }
        if &data[at + 30..at + 30 + name_len] == name {
            return Ok(Some((at, end)));
        }
        at = end;
    }
    Ok(None)
}

/// The reference of `name` within an inode reference item: where it starts and ends, and its directory index.
fn find_ref(data: &[u8], name: &[u8]) -> Result<Option<(usize, usize, u64)>> {
    let mut at = 0;
    while at < data.len() {
        let length = le16(data, at + 8)? as usize;
        let end = at + 10 + length;
        if end > data.len() {
            return Err(BAD);
        }
        if &data[at + 10..end] == name {
            return Ok(Some((at, end, le64(data, at)?)));
        }
        at = end;
    }
    Ok(None)
}

/// The folder a change happens in, and the name in it.
struct Place<'a> {
    dir: Node,
    name: &'a [u8],
}

impl Btrfs {
    fn place<'a>(&mut self, path: &'a str) -> Result<Place<'a>> {
        let path = path.trim_end_matches('/');
        let (parent, name) = path.rsplit_once('/').ok_or("btrfs: no such path")?;
        if name.is_empty() || name == "." || name == ".." || name.len() > 255 || name.contains('\0') {
            return Err("btrfs: not a usable name");
        }
        let dir = self.lookup(parent)?;
        self.writable_tree(dir.tree)?;
        if dir.ino == STUB_INO {
            return Err("btrfs: a snapshot's placeholder for a subvolume takes no files");
        }
        let inode = self.inode_item(dir)?;
        if le32(&inode, 52)? & 0xF000 != 0x4000 {
            return Err("not a directory");
        }
        Self::unprotected(&inode)?;
        Ok(Place { dir, name: name.as_bytes() })
    }

    /// Where a name leads: the key of its inode item (or of a subvolume) and its type.
    fn entry(&mut self, dir: Node, name: &[u8]) -> Result<Option<(Key, u8)>> {
        let tree = self.tree(dir.tree)?;
        let key = Key::new(dir.ino, DIR_ITEM, name_hash(name));
        let Some((_, data)) = self.search(tree, key, key)?.pop() else { return Ok(None) };
        let Some((at, _)) = find_entry(&data, name)? else { return Ok(None) };
        Ok(Some((Key::read(&data, at)?, *data.get(at + 29).ok_or(BAD)?)))
    }

    /// Adds to the item at `key`, or makes it.
    fn append_item(&mut self, tree: u64, key: Key, piece: Vec<u8>) -> Result<()> {
        self.modify(tree, key, |items| match items.binary_search_by(|(k, _)| k.cmp(&key)) {
            Ok(at) => {
                items[at].1.extend_from_slice(&piece);
                Ok(())
            }
            Err(_) => insert(items, key, piece),
        })
    }

    /// Cuts `from..to` out of the item at `key`; an emptied item goes.
    fn cut_item(&mut self, tree: u64, key: Key, from: usize, to: usize) -> Result<()> {
        self.modify(tree, key, |items| {
            let data = item(items, key)?;
            if from > to || to > data.len() {
                return Err(BAD);
            }
            data.drain(from..to);
            if data.is_empty() {
                remove(items, key)?;
            }
            Ok(())
        })
    }

    /// Enters an inode into a folder under a new name: both folder entries, the back reference and the folder's size.
    fn add_name(&mut self, place: &Place, ino: u64, kind: u8) -> Result<()> {
        let (dir, name) = (place.dir, place.name);
        let tree = self.tree(dir.tree)?;
        let low = Key::new(dir.ino, DIR_INDEX, 0);
        let entries = self.search(tree, low, Key::new(dir.ino, DIR_INDEX, u64::MAX))?;
        let index = match entries.last() {
            Some((key, _)) => key.offset.checked_add(1).ok_or(BAD)?.max(2),
            None => 2,
        };
        let mut entry = alloc::vec![0u8; 30];
        entry[0..8].copy_from_slice(&ino.to_le_bytes());
        entry[8] = INODE_ITEM;
        entry[17..25].copy_from_slice(&self.txn.generation.to_le_bytes());
        entry[27..29].copy_from_slice(&(name.len() as u16).to_le_bytes());
        entry[29] = kind;
        entry.extend_from_slice(name);
        self.append_item(dir.tree, Key::new(dir.ino, DIR_ITEM, name_hash(name)), entry.clone())?;
        let key = Key::new(dir.ino, DIR_INDEX, index);
        self.modify(dir.tree, key, |items| insert(items, key, entry))?;
        let mut back = index.to_le_bytes().to_vec();
        back.extend_from_slice(&(name.len() as u16).to_le_bytes());
        back.extend_from_slice(name);
        self.append_item(dir.tree, Key::new(ino, INODE_REF, dir.ino), back)?;
        self.resize_folder(dir, 2 * name.len() as i64)
    }

    /// Takes a name out of a folder.
    fn drop_name(&mut self, place: &Place, ino: u64) -> Result<()> {
        let (dir, name) = (place.dir, place.name);
        let tree = self.tree(dir.tree)?;
        let key = Key::new(ino, INODE_REF, dir.ino);
        let refs = self.search(tree, key, key)?.pop();
        let found = refs.as_ref().map(|(_, data)| find_ref(data, name)).transpose()?.flatten();
        // a file with very many links keeps some of them elsewhere
        let (from, to, index) = found.ok_or("btrfs: this kind of hard link cannot be changed yet")?;
        self.cut_item(dir.tree, key, from, to)?;
        self.drop_entries(place, index)
    }

    /// Takes both folder entries of a name away; `index` is that of the one in listing order.
    fn drop_entries(&mut self, place: &Place, index: u64) -> Result<()> {
        let (dir, name) = (place.dir, place.name);
        let key = Key::new(dir.ino, DIR_ITEM, name_hash(name));
        let tree = self.tree(dir.tree)?;
        let (_, data) = self.search(tree, key, key)?.pop().ok_or(BAD)?;
        let (from, to) = find_entry(&data, name)?.ok_or(BAD)?;
        self.cut_item(dir.tree, key, from, to)?;
        let key = Key::new(dir.ino, DIR_INDEX, index);
        self.modify(dir.tree, key, |items| {
            if find_entry(&remove(items, key)?, name)?.is_none() {
                return Err(BAD);
            }
            Ok(())
        })?;
        self.resize_folder(dir, -2 * name.len() as i64)
    }

    /// Removes a snapshot's placeholder for a nested subvolume: folder entries only, there is nothing behind them.
    fn drop_stub(&mut self, place: &Place) -> Result<()> {
        let dir = place.dir;
        let tree = self.tree(dir.tree)?;
        let low = Key::new(dir.ino, DIR_INDEX, 0);
        for (key, data) in self.search(tree, low, Key::new(dir.ino, DIR_INDEX, u64::MAX))? {
            if find_entry(&data, place.name)?.is_some() {
                return self.drop_entries(place, key.offset);
            }
        }
        Err(BAD)
    }

    fn resize_folder(&mut self, dir: Node, change: i64) -> Result<()> {
        self.update_inode(dir, true, |inode| {
            let size = le64(inode, 16)?.checked_add_signed(change).ok_or(BAD)?;
            inode[16..24].copy_from_slice(&size.to_le_bytes());
            Ok(())
        })
    }

    /// A new, empty file or folder; owner and copy-on-write settings come from the folder it is made in.
    pub(super) fn create(&mut self, path: &str, folder: bool) -> Result<Node> {
        let place = self.place(path)?;
        if self.entry(place.dir, place.name)?.is_some() {
            return Err("that name is taken");
        }
        self.keep_reserve();
        let parent = self.inode_item(place.dir)?;
        let tree = self.tree(place.dir.tree)?;
        let last = self.last_before(tree, Key::new(LAST_FREE, 0, 0))?.ok_or(BAD)?;
        let ino = last.object.max(255) + 1;
        if ino >= LAST_FREE {
            return Err("btrfs: no inode numbers left");
        }
        // no copy on write (and so no checksums), no compression, compression: inherited as Linux does it
        let mut flags = le64(&parent, 64)? & (0x2 | 0x8 | 0x800);
        if flags & 0x2 != 0 && !folder {
            flags |= write::NODATASUM;
        }
        let (generation, now) = (self.txn.generation, crate::clock::unix_time());
        let mut inode = alloc::vec![0u8; 160];
        inode[0..8].copy_from_slice(&generation.to_le_bytes());
        inode[8..16].copy_from_slice(&generation.to_le_bytes());
        inode[40..44].copy_from_slice(&1u32.to_le_bytes()); // links
        inode[44..52].copy_from_slice(&parent[44..52]); // owner and group
        // a folder in a set-group-ID folder passes that on
        let group = if folder { le32(&parent, 52)? & 0o2000 } else { 0 };
        let mode: u32 = group | if folder { 0o040_755 } else { 0o100_644 };
        inode[52..56].copy_from_slice(&mode.to_le_bytes());
        inode[64..72].copy_from_slice(&flags.to_le_bytes());
        for time in [112, 124, 136, 148] {
            inode[time..time + 8].copy_from_slice(&now.to_le_bytes());
        }
        let key = Key::new(ino, INODE_ITEM, 0);
        let node = Node { tree: place.dir.tree, ino };
        self.modify(node.tree, key, |items| insert(items, key, inode))?;
        self.add_name(&place, ino, if folder { FOLDER } else { FILE })?;
        Ok(node)
    }

    /// The refusals `unlink` has for a file with one name, without changing anything: for a removal that takes more
    /// than one transaction, which must not end in a refusal with the data gone already.
    pub(super) fn check_unlink(&mut self, path: &str, ino: u64) -> Result<()> {
        let place = self.place(path)?;
        let (location, _) = self.entry(place.dir, place.name)?.ok_or("not found")?;
        if location.kind != INODE_ITEM || location.object != ino {
            return Err(BAD);
        }
        // the folder's size counts every name twice
        if le64(&self.inode_item(place.dir)?, 16)? < 2 * place.name.len() as u64 {
            return Err(BAD);
        }
        let tree = self.tree(place.dir.tree)?;
        let key = Key::new(ino, INODE_REF, place.dir.ino);
        let refs = self.search(tree, key, key)?.pop();
        let found = refs.as_ref().map(|(_, data)| find_ref(data, place.name)).transpose()?.flatten();
        let (from, to, index) = found.ok_or("btrfs: this kind of hard link cannot be changed yet")?;
        if refs.is_some_and(|(_, data)| (from, to) != (0, data.len())) {
            return Err("btrfs: the link count does not match the links");
        }
        let listed = Key::new(place.dir.ino, DIR_INDEX, index);
        let (_, data) = self.search(tree, listed, listed)?.pop().ok_or(BAD)?;
        find_entry(&data, place.name)?.ok_or(BAD)?;
        let mut names = 0;
        self.each(tree, Key::new(ino, 0, 0), Key::new(ino, u8::MAX, u64::MAX), &mut |key, _| {
            match key.kind {
                EXTENT_DATA | INODE_ITEM | XATTR_ITEM => {}
                INODE_REF if key.offset == place.dir.ino => names += 1,
                INODE_REF | INODE_EXTREF => return Err("btrfs: the link count does not match the links"),
                _ => return Err("btrfs: the file has records that are not understood"),
            }
            Ok(())
        })?;
        if names != 1 {
            return Err(BAD);
        }
        Ok(())
    }

    /// Removes a file or an empty folder.
    pub(super) fn unlink(&mut self, path: &str) -> Result<()> {
        let place = self.place(path)?;
        let (location, _) = self.entry(place.dir, place.name)?.ok_or("not found")?;
        if location.kind != INODE_ITEM {
            if location.kind == ROOT_ITEM && !self.holds_subvolume(place.dir, location.object, place.name)? {
                return self.drop_stub(&place);
            }
            return Err("btrfs: subvolumes cannot be removed yet");
        }
        let node = Node { tree: place.dir.tree, ino: location.object };
        let inode = self.inode_item(node)?;
        Self::unprotected(&inode)?;
        let folder = le32(&inode, 52)? & 0xF000 == 0x4000;
        let tree = self.tree(node.tree)?;
        if folder {
            let low = Key::new(node.ino, DIR_INDEX, 0);
            let children = self.search(tree, low, Key::new(node.ino, DIR_INDEX, u64::MAX))?;
            if le64(&inode, 16)? != 0 || !children.is_empty() {
                return Err("the folder is not empty");
            }
        }
        let links = le32(&inode, 40)?;
        self.drop_name(&place, node.ino)?;
        if links > 1 && !folder {
            return self.update_inode(node, false, |inode| {
                inode[40..44].copy_from_slice(&(links - 1).to_le_bytes());
                Ok(())
            });
        }
        let tree = self.tree(node.tree)?;
        let items = self.search(tree, Key::new(node.ino, 0, 0), Key::new(node.ino, u8::MAX, u64::MAX))?;
        for (key, data) in items {
            match key.kind {
                EXTENT_DATA => {
                    self.remove_extent(node, key, &data)?;
                }
                INODE_ITEM | XATTR_ITEM => self.modify(node.tree, key, |items| remove(items, key).map(|_| ()))?,
                INODE_REF | INODE_EXTREF => return Err("btrfs: the link count does not match the links"),
                _ => return Err("btrfs: the file has records that are not understood"),
            }
        }
        Ok(())
    }

    /// Another name, in the same or another folder of the same subvolume. `false`: the folders are in different
    /// subvolumes, so the caller has to copy.
    pub(super) fn move_name(&mut self, from: &str, to: &str) -> Result<bool> {
        let old = self.place(from)?;
        let new = self.place(to)?;
        let (location, kind) = self.entry(old.dir, old.name)?.ok_or("not found")?;
        if old.dir.tree == new.dir.tree && old.dir.ino == new.dir.ino && old.name == new.name {
            return Ok(true);
        }
        if location.kind != INODE_ITEM {
            return Err("btrfs: subvolumes cannot be renamed yet");
        }
        if old.dir.tree != new.dir.tree {
            return Ok(false);
        }
        if self.entry(new.dir, new.name)?.is_some() {
            return Err("that name is taken");
        }
        if to.strip_prefix(from.trim_end_matches('/')).is_some_and(|rest| rest.starts_with('/')) {
            return Err("a folder cannot be moved into itself");
        }
        let node = Node { tree: old.dir.tree, ino: location.object };
        Self::unprotected(&self.inode_item(node)?)?;
        self.keep_reserve();
        self.drop_name(&old, node.ino)?;
        self.add_name(&new, node.ino, kind)?;
        self.update_inode(node, false, |_| Ok(()))?;
        Ok(true)
    }
}
