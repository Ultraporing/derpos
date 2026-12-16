//! Inodes, folders and file content, and the read side of `FileSystem`.

use super::*;
use crate::crypto::{inflate, lzo, zstd};
use crate::fs::Walk;

impl Btrfs {
    pub(super) fn inode(&mut self, node: Node) -> Result<Inode> {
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
                    Node { tree: location.object, ino: 256 }
                } else {
                    Node { tree: dir.tree, ino: location.object }
                };
                out.push((String::from_utf8_lossy(name).into_owned(), node));
                at += 30 + name_len + data_len;
            }
        }
        Ok(out)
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

    fn content(&mut self, node: Node, max: u64) -> Result<Vec<u8>> {
        let size = self.inode(node)?.size.min(max);
        let tree = self.tree(node.tree)?;
        let items = self.search(tree, Key::new(node.ino, EXTENT_DATA, 0), Key::new(node.ino, EXTENT_DATA, u64::MAX))?;
        let mut out = alloc::vec![0u8; size as usize];
        for (key, e) in items {
            if key.offset >= size {
                continue;
            }
            let (ram, compression, kind) = (le64(&e, 8)?, *e.get(16).ok_or(BAD)?, *e.get(20).ok_or(BAD)?);
            if *e.get(17).ok_or(BAD)? != 0 || le16(&e, 18)? != 0 {
                return Err("btrfs: encrypted or specially encoded extent");
            }
            let piece: Vec<u8> = match kind {
                0 => {
                    let raw = e.get(21..).ok_or(BAD)?;
                    Self::decode(raw, compression, ram)?
                }
                1 => {
                    let (disk, disk_len, skip, num) = (le64(&e, 21)?, le64(&e, 29)?, le64(&e, 37)?, le64(&e, 45)?);
                    if disk == 0 {
                        continue; // a hole
                    }
                    if num > max_file() || disk_len > 2 * max_file() || skip > ram.max(num).saturating_add(disk_len) {
                        return Err(BAD);
                    }
                    if compression == 0 {
                        let mut buffer = alloc::vec![0u8; num as usize];
                        self.read_logical(disk.checked_add(skip).ok_or(BAD)?, &mut buffer)?;
                        buffer
                    } else {
                        let mut raw = alloc::vec![0u8; disk_len as usize];
                        self.read_logical(disk, &mut raw)?;
                        let all = Self::decode(&raw, compression, ram)?;
                        all.get(skip as usize..skip.checked_add(num).ok_or(BAD)? as usize).ok_or(BAD)?.to_vec()
                    }
                }
                _ => continue, // preallocated: zeros
            };
            let start = key.offset as usize;
            let length = piece.len().min(out.len() - start);
            out[start..start + length].copy_from_slice(&piece[..length]);
        }
        Ok(out)
    }

    /// btrfs LZO: a total length, then pieces of one sector each (length and LZO1X data),
    /// none of which crosses a 4 KiB page.
    fn lzo(raw: &[u8], ram: u64) -> Result<Vec<u8>> {
        let total = (le32(raw, 0)? as usize).min(raw.len());
        let mut out = Vec::new();
        let mut at = 4;
        while at + 4 <= total && (out.len() as u64) < ram {
            if 4096 - at % 4096 < 4 {
                at = at.next_multiple_of(4096);
                continue;
            }
            let length = le32(raw, at)? as usize;
            at += 4;
            let piece = raw.get(at..at + length).ok_or(BAD)?;
            out.extend_from_slice(&lzo::decompress(piece, 8192)?);
            at += length;
            if out.len() as u64 > ram.min(max_file()) + 8192 {
                return Err(BAD);
            }
        }
        out.truncate(ram as usize);
        Ok(out)
    }

    fn decode(raw: &[u8], compression: u8, ram: u64) -> Result<Vec<u8>> {
        match compression {
            0 => Ok(raw.to_vec()),
            1 => {
                // the stream may hold the zero padding of the last page: cut at ram_bytes
                let mut data = inflate::zlib_decompress(raw, ram.min(max_file()) as usize + 65536)?;
                data.truncate(ram as usize);
                Ok(data)
            }
            3 => {
                let mut data = zstd::decompress(raw, ram.min(max_file()) as usize + 65536)?;
                data.truncate(ram as usize);
                Ok(data)
            }
            2 => Self::lzo(raw, ram),
            _ => Err("btrfs: unknown compression"),
        }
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
    fn name(&self) -> &'static str {
        "btrfs"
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
        self.overwrite(path, data)
    }

    fn mkdir(&mut self, _path: &str) -> Result<()> {
        Err(self.not_yet("btrfs: creating folders is not supported yet"))
    }

    fn remove(&mut self, _path: &str) -> Result<()> {
        Err(self.not_yet("btrfs: removing is not supported yet"))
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
