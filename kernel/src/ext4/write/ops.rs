//! Whole-file operations: write, mkdir, remove.

use super::*;

impl Writer {
    /// Allocates blocks for `data` and points the inode's new tree at them.
    pub(super) fn set_content<'a>(&self, tx: &mut Tx<'a>, node: &mut Node, data: &'a [u8], goal: u32) -> Result<()> {
        let bs = self.bs();
        let count = data.len().div_ceil(bs) as u64;
        let mut extents = Vec::new();
        let mut logical = 0;
        for (start, length) in self.allocate(tx, count, goal)? {
            extents.push(Extent { logical, physical: start, length, unwritten: false });
            let from = logical as usize * bs;
            let to = data.len().min((logical + length) as usize * bs);
            tx.data.push((start, &data[from..to]));
            logical += length;
        }
        let leaves = self.build_tree(tx, node, &extents, goal)?;
        node.set_size(data.len() as u64);
        let xattr = (node.xattr_block() != 0) as u64;
        node.set_blocks(count + leaves + xattr, bs);
        Ok(())
    }

    pub(super) fn plan_write<'a>(&self, tx: &mut Tx<'a>, path: &str, data: &'a [u8]) -> Result<()> {
        if data.len() > MAX_WRITE {
            return Err("file too large (limit 32 MiB)");
        }
        let (mut dir, name) = self.parent(tx, path)?;
        let goal = self.goal_of(&dir);
        if let Some(number) = self.find(tx, &dir, name)? {
            // Replace the content; the inode (owner, mode, links) stays.
            let mut node = self.load(tx, number)?;
            match node.kind() {
                TYPE_FILE => {}
                TYPE_DIR => return Err("is a directory"),
                _ => return Err("not a regular file"),
            }
            if number < self.first_inode || node.links() == 0 {
                return Err(DAMAGED);
            }
            if node.flags() & FROZEN != 0 {
                return Err("file is protected (immutable, append-only, encrypted or similar)");
            }
            let old = Node { number, raw: node.raw.clone() };
            // New blocks first, so the old ones cannot be reused here.
            self.set_content(tx, &mut node, data, goal)?;
            self.release_content(tx, &old)?;
            // Like Linux: new content drops set-user-ID and set-group-ID.
            let mut mode = node.mode() & !0o4000;
            if mode & 0o010 != 0 {
                mode &= !0o2000;
            }
            wr16(&mut node.raw, 0, mode);
            node.touch(self.time, true);
            return self.store(tx, &mut node);
        }
        let mut node = self.allocate_inode(tx, goal, false)?;
        wr16(&mut node.raw, 0, TYPE_FILE | 0o644);
        self.inherit_owner(&mut node, &dir);
        node.set_links(1);
        self.set_content(tx, &mut node, data, goal)?;
        self.store(tx, &mut node)?;
        self.insert(tx, &mut dir, name, node.number, 1)?;
        dir.touch(self.time, true);
        self.store(tx, &mut dir)
    }

    /// New files belong to root; set-group-ID directories pass on their group.
    pub(super) fn inherit_owner(&self, node: &mut Node, dir: &Node) {
        if dir.mode() & 0o2000 != 0 {
            for at in [0x18, 0x7A] {
                node.raw[at..at + 2].copy_from_slice(&dir.raw[at..at + 2]);
            }
        }
    }

    pub(super) fn plan_mkdir(&self, tx: &mut Tx, path: &str) -> Result<()> {
        let (mut dir, name) = self.parent(tx, path)?;
        if self.find(tx, &dir, name)?.is_some() {
            return Err("already exists");
        }
        let links = dir.links();
        let nlink = self.ro_compat & DIR_NLINK != 0;
        if links >= MAX_LINKS {
            return Err("too many subdirectories");
        }
        let goal = self.goal_of(&dir);
        let mut node = self.allocate_inode(tx, goal, true)?;
        wr16(&mut node.raw, 0, TYPE_DIR | 0o755 | (dir.mode() & 0o2000));
        self.inherit_owner(&mut node, &dir);
        node.set_links(2);
        let block = self.allocate(tx, 1, goal)?[0].0;
        self.build_tree(tx, &mut node, &[Extent { logical: 0, physical: block, length: 1, unwritten: false }], goal)?;
        node.set_size(self.bs() as u64);
        node.set_blocks(1, self.bs());
        let end = self.leaf_end();
        let mut data = alloc::vec![0u8; self.bs()];
        put_record(&mut data, 0, 12, node.number, b".", 2);
        put_record(&mut data, 12, end - 12, dir.number, b"..", 2);
        if self.metadata_csum() {
            put_record(&mut data, end, 12, 0, b"", 0xDE);
        }
        self.store_new(tx, &node, block, data);
        self.store(tx, &mut node)?;
        self.insert(tx, &mut dir, name, node.number, 2)?;
        // A link count of 1 means "too many to count" (dir_nlink).
        if !(nlink && links == 1) {
            dir.set_links(links + 1);
        }
        dir.touch(self.time, true);
        self.store(tx, &mut dir)
    }

    pub(super) fn plan_remove(&self, tx: &mut Tx, path: &str) -> Result<()> {
        tx.unlink = true;
        let (mut dir, name) = self.parent(tx, path)?;
        let number = self.find(tx, &dir, name)?.ok_or("not found")?;
        if number < self.first_inode || number == dir.number || (dir.number == ROOT && name == b"lost+found") {
            return Err("refusing to remove a system file");
        }
        let mut node = self.load(tx, number)?;
        if node.flags() & FROZEN != 0 {
            return Err("file is protected (immutable, append-only, encrypted or similar)");
        }
        let directory = node.kind() == TYPE_DIR;
        if directory {
            let mut empty = true;
            let mut parent_matches = false;
            self.scan(tx, &node, |inode, n| {
                if n == b".." {
                    parent_matches = inode == dir.number;
                } else if n != b"." {
                    empty = false;
                }
                empty
            })?;
            if !empty {
                return Err("directory not empty");
            }
            if !parent_matches || node.links() > 2 {
                return Err(DAMAGED);
            }
        }
        if node.links() == 0 {
            return Err(DAMAGED);
        }
        self.delete_entry(tx, &dir, name)?;
        if directory || node.links() == 1 {
            if node.xattr_block() != 0 {
                return Err("cannot delete: has an external attribute block");
            }
            self.release_content(tx, &node)?;
            self.release_inode(tx, number, directory)?;
            let extents = node.flags() & EXTENTS != 0;
            node.raw[0x28..0x28 + 60].fill(0);
            if extents {
                wr16(&mut node.raw, 0x28, 0xF30A);
                wr16(&mut node.raw, 0x2C, 4);
            }
            node.set_links(0);
            node.set_size(0);
            node.set_blocks(0, self.bs());
            wr32(&mut node.raw, 0x14, self.time); // deletion time
        } else {
            let links = node.links() - 1;
            node.set_links(links);
        }
        node.touch(self.time, false);
        self.store(tx, &mut node)?;
        if directory {
            let links = dir.links();
            if links > 2 {
                dir.set_links(links - 1);
            } else if links != 1 {
                return Err(DAMAGED);
            }
        }
        dir.touch(self.time, true);
        self.store(tx, &mut dir)
    }
}
