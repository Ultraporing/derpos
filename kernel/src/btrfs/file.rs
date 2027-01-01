//! Inodes, folders and file content, and the read side of `FileSystem`.

use super::*;
use crate::fs::Space;
use crate::fs::Walk;

impl Btrfs {
    pub(super) fn inode(&mut self, node: Node) -> Result<Inode> {
        if node.ino == STUB_INO {
            return Ok(Inode { size: 0, mode: 0o040_755 });
        }
        let tree = self.tree(node.tree)?;
        let items = self.search(tree, Key::new(node.ino, INODE_ITEM, 0), Key::new(node.ino, INODE_ITEM, 0))?;
        let (_, data) = items.first().ok_or("not found")?;
        Ok(Inode { size: le64(data, 16)?, mode: le32(data, 52)? })
    }

    /// Names, kinds and nodes in a folder.
    fn entries(&mut self, dir: Node) -> Result<Vec<(String, Node)>> {
        let tree = self.tree(dir.tree)?;
        let items = self.search(tree, Key::new(dir.ino, DIR_INDEX, 0), Key::new(dir.ino, DIR_INDEX, u64::MAX))?;
        let mut out = Vec::new();
        for (_, data) in items {
            let mut at = 0;
            while at + 30 <= data.len() {
                let location = Key::read(&data, at)?;
                let (data_len, name_len) = (le16(&data, at + 25)? as usize, le16(&data, at + 27)? as usize);
                let name = data.get(at + 30..at + 30 + name_len).ok_or(BAD)?;
                // a subvolume is entered at the root folder of its own tree
                let node = if location.kind == ROOT_ITEM {
                    // a snapshot keeps the name of a subvolume nested in its source, which is not part of it
                    if self.holds_subvolume(dir, location.object, name)? {
                        Node { tree: location.object, ino: 256 }
                    } else {
                        Node { tree: dir.tree, ino: STUB_INO }
                    }
                } else {
                    Node { tree: dir.tree, ino: location.object }
                };
                out.push((String::from_utf8_lossy(name).into_owned(), node));
                at += 30 + name_len + data_len;
            }
        }
        Ok(out)
    }

    /// Is the subvolume `child` really in this folder of this tree under this name?
    pub(super) fn holds_subvolume(&mut self, dir: Node, child: u64, name: &[u8]) -> Result<bool> {
        let key = Key::new(dir.tree, ROOT_REF, child);
        let Some((_, data)) = self.search(self.root_tree, key, key)?.pop() else { return Ok(false) };
        let length = le16(&data, 16)? as usize;
        Ok(le64(&data, 0)? == dir.ino && data.get(18..18 + length) == Some(name))
    }

    pub(super) fn lookup(&mut self, path: &str) -> Result<Node> {
        let mut node = Node { tree: self.default_subvolume, ino: 256 };
        // inode numbers repeat in every subvolume: the folder is the pair
        let key = |n: Node| n.tree.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ n.ino;
        let mut walk = Walk::new(key(node));
        for part in path.split('/').filter(|p| !p.is_empty()) {
            if self.inode(node)?.mode & 0xF000 != 0x4000 {
                return Err("not a directory");
            }
            node = self.entries(node)?.into_iter().find(|(name, _)| name == part).ok_or("not found")?.1;
            walk.enter(key(node))?;
        }
        Ok(node)
    }
}

impl Btrfs {
    /// What `list` and `stat` report for an inode; a symbolic link carries its target.
    fn kind(&mut self, node: Node, mode: u32) -> Kind {
        match mode & 0xF000 {
            0x4000 => Kind::Directory,
            0xA000 => Kind::Symlink(
                self.content(node, 4096).map(|d| String::from_utf8_lossy(&d).into_owned()).unwrap_or_default(),
            ),
            _ => Kind::File,
        }
    }
}

impl FileSystem for Btrfs {
    fn case_sensitive(&self) -> bool {
        true
    }

    fn name(&self) -> &'static str {
        "btrfs"
    }

    fn space(&mut self) -> Option<Space> {
        let mut sb = [0u8; 512];
        self.volume.read(128, &mut sb).ok()?; // the superblock at 64 KiB
        let le = |at: usize| u64::from_le_bytes(sb[at..at + 8].try_into().unwrap());
        let total = le(0x70) / 4096;
        Some(Space { block: 4096, total, free: total.saturating_sub(le(0x78) / 4096) })
    }

    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let directory = self.lookup(path)?;
        if self.inode(directory)?.mode & 0xF000 != 0x4000 {
            return Err("not a directory");
        }
        let mut out = Vec::new();
        for (name, node) in self.entries(directory)? {
            let inode = self.inode(node)?;
            let kind = self.kind(node, inode.mode);
            out.push(DirEntry { name, kind, size: inode.size });
        }
        Ok(out)
    }

    fn stat(&mut self, path: &str) -> Result<DirEntry> {
        let node = self.lookup(path)?;
        let inode = self.inode(node)?;
        let name = path.trim_end_matches('/').rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("/");
        Ok(DirEntry { name: String::from(name), kind: self.kind(node, inode.mode), size: inode.size })
    }

    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        self.transact(|fs| {
            let node = match fs.lookup(path) {
                Ok(node) => {
                    fs.writable_tree(node.tree)?;
                    node
                }
                Err("not found") => fs.create(path, false)?,
                Err(e) => return Err(e),
            };
            fs.change_content(node, 0, data, data.len() as u64)
        })
    }

    fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<()> {
        self.transact(|fs| {
            let node = fs.lookup(path)?;
            fs.writable_tree(node.tree)?;
            let size = le64(&fs.inode_item(node)?, 16)?;
            let end = offset.checked_add(data.len() as u64).ok_or("file too large")?;
            fs.change_content(node, offset, data, size.max(end))
        })
    }

    fn set_len(&mut self, path: &str, len: u64) -> Result<()> {
        self.trim(path, len, false)?;
        self.transact(|fs| {
            let node = fs.lookup(path)?;
            fs.writable_tree(node.tree)?;
            fs.change_content(node, len, &[], len)
        })
    }

    fn mkdir(&mut self, path: &str) -> Result<()> {
        self.transact(|fs| fs.create(path, true).map(|_| ()))
    }

    fn remove(&mut self, path: &str) -> Result<()> {
        self.trim(path, 0, true)?;
        self.transact(|fs| fs.unlink(path))
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<bool> {
        self.transact(|fs| fs.move_name(from, to))
    }

    fn renames(&self) -> bool {
        self.writable
    }

    fn ranges(&self) -> bool {
        true
    }

    /// Reads only the extents that overlap the range.
    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize> {
        // a failed lookup keeps the old entry: a read through a link fails before it is followed
        let writes = self.volume.writes();
        let known = |last: &(String, extents::Layout, u64)| {
            last.0 == path && last.2 == writes && last.1.covers(offset, out.len())
        };
        if !self.last.as_ref().is_some_and(known) {
            let node = self.lookup(path)?;
            let inode = self.inode(node)?;
            match inode.mode & 0xF000 {
                0x8000 => {}
                0x4000 => return Err("is a directory"),
                0xA000 => return Err("is a symbolic link (not followed yet)"),
                _ => return Err("not a regular file"),
            }
            let layout = self.layout_around(node, inode.size, offset, out.len())?;
            self.last = Some((String::from(path), layout, writes));
        }
        let Some((name, mut file, writes)) = self.last.take() else { return Err("not found") };
        let n = (out.len() as u64).min(file.size.saturating_sub(offset)) as usize;
        let result = self.fill(&mut file, offset, &mut out[..n]);
        self.last = Some((name, file, writes));
        result.map(|()| n)
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        let node = self.lookup(path)?;
        let inode = self.inode(node)?;
        match inode.mode & 0xF000 {
            0x8000 => {
                if inode.size > max_file() {
                    return Err("file too big for DerpOS (64 MiB)");
                }
                self.content(node, max_file())
            }
            0x4000 => Err("is a directory"),
            0xA000 => Err("is a symbolic link (not followed yet)"),
            _ => Err("not a regular file"),
        }
    }
}
