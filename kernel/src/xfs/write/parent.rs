//! Parent pointers (`mkfs.xfs -n parent=1`): every name of a file or folder is also an extended attribute of it: the
//! name is the attribute's name, its value the folder's inode number and generation. Only attributes that lie in the
//! inode (the short form) are changed. Linux moves them to blocks when they outgrow it (many hard links, large other
//! attributes); such a file cannot be renamed or lose one of several names here.

use super::inode::{BTREE, Dinode, EXTENTS, LOCAL};
use super::{Txn, put16};
use crate::block::Result;
use crate::xfs::{BAD, be16, be32, be64};
use alloc::vec::Vec;

/// `XFS_ATTR_PARENT` in the flags of an attribute.
const PARENT: u8 = 0x08;
/// The value of a parent pointer: inode number and generation of the folder.
const VALUE: usize = 12;
/// Header of the short form: total size, number of entries, padding.
const HEADER: usize = 4;
/// What the data fork keeps at least, as in Linux (the root of an extent tree with three pointers); a device keeps
/// the eight bytes of its number.
const MIN_DATA: usize = 56;
const MIN_DEVICE: usize = 8;
const NO_ROOM: &str = "XFS: the file has too many names or attributes for its inode; DerpOS cannot change its names";

/// A name a file has: in which folder, and which.
#[derive(Clone, Copy)]
pub struct Link<'a> {
    pub folder: &'a Dinode,
    pub name: &'a [u8],
}

impl Link<'_> {
    fn value(&self) -> Result<[u8; VALUE]> {
        let mut value = [0; VALUE];
        value[..8].copy_from_slice(&self.folder.number.to_be_bytes());
        value[8..].copy_from_slice(&be32(&self.folder.raw, 92)?.to_be_bytes());
        Ok(value)
    }
}

/// The entries of a short form attribute fork, each as it is on disk (lengths, flags, name, value).
fn entries(fork: &[u8]) -> Result<Vec<Vec<u8>>> {
    let total = be16(fork, 0)? as usize;
    let count = *fork.get(2).ok_or(BAD)?;
    if total < HEADER || total > fork.len() {
        return Err("damaged XFS: bad attributes");
    }
    let mut out = Vec::new();
    let mut at = HEADER;
    for _ in 0..count {
        let head = fork.get(at..at + 3).ok_or(BAD)?;
        let end = at + 3 + head[0] as usize + head[1] as usize;
        if head[0] == 0 || end > total {
            return Err("damaged XFS: bad attributes");
        }
        out.push(fork[at..end].to_vec());
        at = end;
    }
    if at != total {
        return Err("damaged XFS: bad attributes");
    }
    Ok(out)
}

fn entry(name: &[u8], value: &[u8]) -> Vec<u8> {
    let mut out = alloc::vec![name.len() as u8, value.len() as u8, PARENT];
    out.extend_from_slice(name);
    out.extend_from_slice(value);
    out
}

impl Txn<'_> {
    /// Takes the name `old` and gives the name `new` to the parent pointers of `inode`; nothing to do on a volume
    /// without them. The caller puts the inode.
    pub fn relink(&mut self, inode: &mut Dinode, old: Option<Link>, new: Option<Link>) -> Result<()> {
        if !self.geo.parent {
            return Ok(());
        }
        let mut list = match (inode.raw[82], inode.attr_format()) {
            (0, _) => Vec::new(),
            (_, LOCAL) => entries(&inode.raw[inode.attr_fork()])?,
            // no attributes left
            (_, EXTENTS) if inode.attr_extent_count() == 0 => Vec::new(),
            _ => return Err(NO_ROOM),
        };
        if let Some(link) = old {
            let gone = entry(link.name, &link.value()?);
            let at = list.iter().position(|e| *e == gone).ok_or("damaged XFS: a parent pointer is missing")?;
            list.remove(at);
        }
        if let Some(link) = new {
            list.push(entry(link.name, &link.value()?));
        }
        let total = HEADER + list.iter().map(Vec::len).sum::<usize>();
        let count = u8::try_from(list.len()).map_err(|_| NO_ROOM)?;
        let mut fork = alloc::vec![0u8; HEADER];
        put16(&mut fork, 0, u16::try_from(total).map_err(|_| NO_ROOM)?);
        fork[2] = count;
        list.iter().for_each(|e| fork.extend_from_slice(e));
        if total > inode.attr_fork().len() || inode.raw[82] == 0 {
            self.widen_attributes(inode, total)?;
        }
        let range = inode.attr_fork();
        inode.raw[range.clone()].fill(0);
        inode.raw[range.start..range.start + total].copy_from_slice(&fork);
        inode.raw[83] = LOCAL;
        Ok(())
    }

    /// Moves the border between the two forks so that the attributes have `need` bytes, and stores the data fork anew
    /// in what is left: a short folder may become a block, an extent list a tree.
    fn widen_attributes(&mut self, inode: &mut Dinode, need: usize) -> Result<()> {
        let whole = inode.data_fork().len() + inode.attr_fork().len();
        let least = if inode.format() == 0 { MIN_DEVICE } else { MIN_DATA };
        let data = whole.checked_sub(need.next_multiple_of(8)).filter(|&n| n >= least).ok_or(NO_ROOM)?;
        let border = u8::try_from(data / 8).map_err(|_| NO_ROOM)?;
        match inode.format() {
            LOCAL if inode.is_dir() => {
                let folder = self.read_directory(inode)?;
                inode.set_border(border);
                self.store_directory(inode, &folder)
            }
            // a short symbolic link
            LOCAL => {
                let length = usize::try_from(inode.size()).map_err(|_| BAD)?;
                let start = inode.data_fork().start;
                if length > data.min(inode.data_fork().len()) {
                    return Err(NO_ROOM);
                }
                let content = inode.raw[start..start + length].to_vec();
                inode.set_border(border);
                inode.set_local(&content)
            }
            EXTENTS | BTREE => {
                let (list, tree) = self.data_extents(inode)?;
                let had = list.iter().try_fold(tree.len() as u64, |sum, e| sum.checked_add(e.count));
                let others = had.and_then(|n| inode.blocks().checked_sub(n));
                let others = others.ok_or("damaged XFS: the block count is wrong")?;
                inode.set_border(border);
                let tree = self.store_extents(inode, &list, &tree)?;
                inode.set_fork_blocks(&list, tree, others)
            }
            // a device: its number needs the eight bytes there are at least
            0 => {
                let range = inode.data_fork();
                let number = be64(&inode.raw, range.start)?;
                inode.set_border(border);
                let range = inode.data_fork();
                inode.raw[range.clone()].fill(0);
                inode.raw[range.start..range.start + 8].copy_from_slice(&number.to_be_bytes());
                Ok(())
            }
            _ => Err("XFS: this kind of file cannot be changed"),
        }
    }
}
