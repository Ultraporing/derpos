//! Renaming and moving: the new entry is added, the old one removed, both pointing at the same inode. The block that
//! loses the old entry is written after the one that gains the new one, so an interrupted rename leaves a name (and
//! the superblock unclean, for e2fsck).

use super::*;

/// Where the htree root keeps its entries (see htree.rs).
const ROOT_ENTRIES: usize = 0x20;

/// The file type byte of a directory record.
fn record_kind(mode: u16) -> u8 {
    match mode & TYPE_MASK {
        TYPE_FILE => 1,
        TYPE_DIR => 2,
        0x2000 => 3,
        0x6000 => 4,
        0x1000 => 5,
        0xC000 => 6,
        TYPE_LINK => 7,
        _ => 0,
    }
}

impl Writer {
    pub(super) fn plan_rename(&self, tx: &mut Tx, from: &str, to: &str) -> Result<()> {
        let (mut old_dir, old_name) = self.parent(tx, from)?;
        let (mut dir, name) = self.parent(tx, to)?;
        let same = old_dir.number == dir.number;
        let number = self.find(tx, &old_dir, old_name)?.ok_or("not found")?;
        if same && old_name == name {
            return Ok(());
        }
        if number < self.first_inode
            || number == old_dir.number
            || (old_dir.number == ROOT && old_name == b"lost+found")
        {
            return Err("refusing to rename a system file");
        }
        let mut node = self.load(tx, number)?;
        if node.flags() & FROZEN != 0 {
            return Err("file is protected (immutable, append-only, encrypted or similar)");
        }
        if node.links() == 0 {
            return Err(DAMAGED);
        }
        if self.find(tx, &dir, name)?.is_some() {
            return Err("that name is taken");
        }
        let directory = node.kind() == TYPE_DIR;
        let moved = directory && !same;
        if directory {
            self.not_below(tx, number, to)?;
        }
        if moved && dir.links() >= MAX_LINKS {
            return Err("too many subdirectories");
        }

        self.insert(tx, &mut dir, name, number, record_kind(node.mode()))?;
        let source = if same { &dir } else { &old_dir };
        let block = self.delete_entry(tx, source, old_name)?;
        if !tx.fresh.contains(&block) {
            tx.ordered.push(block);
        }
        if moved {
            self.set_dot_dot(tx, &node, old_dir.number, dir.number)?;
            // A link count of 1 means "too many to count" (dir_nlink).
            let links = dir.links();
            if !(self.ro_compat & DIR_NLINK != 0 && links == 1) {
                dir.set_links(links + 1);
            }
            let links = old_dir.links();
            if links > 2 {
                old_dir.set_links(links - 1);
            } else if links != 1 {
                return Err(DAMAGED);
            }
        }
        node.touch(self.time, false);
        self.store(tx, &mut node)?;
        dir.touch(self.time, true);
        self.store(tx, &mut dir)?;
        if !same {
            old_dir.touch(self.time, true);
            self.store(tx, &mut old_dir)?;
        }
        Ok(())
    }

    /// Refuses the folder `number` as a part of its own new path.
    fn not_below(&self, tx: &Tx, number: u32, to: &str) -> Result<()> {
        let mut parts: Vec<&str> = to.split('/').filter(|p| !p.is_empty()).collect();
        parts.pop();
        let mut at = ROOT;
        for part in parts {
            let node = self.load(tx, at)?;
            at = self.find(tx, &node, part.as_bytes())?.ok_or("not found")?;
            if at == number {
                return Err("cannot move a folder into itself");
            }
        }
        Ok(())
    }

    /// Points ".." of a folder that moved at its new parent.
    fn set_dot_dot(&self, tx: &mut Tx, dir: &Node, from: u32, to: u32) -> Result<()> {
        let block = self.directory_blocks(tx, dir)?[0];
        let mut data = self.peek(tx, block)?;
        let r = *self.records(&data)?.get(1).ok_or(DAMAGED)?;
        if r.name_length != 2 || &data[r.at + 8..r.at + 10] != b".." || r.inode != from {
            return Err(DAMAGED);
        }
        if dir.flags() & INDEX == 0 {
            if self.leaf(tx, dir, 0, block)?.is_none() {
                return Err(DAMAGED);
            }
            wr32(&mut data, r.at, to);
            self.store_leaf(tx, dir, block, data);
            return Ok(());
        }
        // the root of a hash index: its checksum follows the index entries
        let count = rd16(&data, ROOT_ENTRIES + 2) as usize;
        if count == 0 || count > self.index_limit(ROOT_ENTRIES) {
            return Err(DAMAGED);
        }
        let at = ROOT_ENTRIES + self.index_limit(ROOT_ENTRIES) * 8 + 4;
        if self.metadata_csum() && rd32(&data, at) != self.index_checksum(dir, &data, ROOT_ENTRIES, count) {
            return Err(CHECKSUM);
        }
        wr32(&mut data, r.at, to);
        if self.metadata_csum() {
            let sum = self.index_checksum(dir, &data, ROOT_ENTRIES, count);
            wr32(&mut data, at, sum);
        }
        tx.directories.insert(block);
        tx.blocks.insert(block, data);
        Ok(())
    }
}
