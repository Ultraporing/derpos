//! Renaming and moving: the directory entry moves, the object keeps its number and data. One transaction, so an
//! interrupted rename leaves either the old or the new name.

use super::*;

impl DerpFs {
    pub(super) fn do_rename(&mut self, from: &str, to: &str) -> Result<()> {
        // the copied tree blocks hold the names: a sensitive one is erased behind the change
        self.secure |= scrub::sensitive(from) || scrub::sensitive(to);
        let (old_dir, old_leaf) = self.resolve_parent(from)?;
        let Lookup::Present(entry) = self.dir_lookup(old_dir.oid, old_leaf.as_bytes())? else {
            return Err("not found");
        };
        let (dir, leaf) = self.resolve_parent(to)?;
        let oid = entry.child;
        if entry.kind == KIND_DIR {
            // no folder of the new path may be the one that moves
            let mut above = String::new();
            for part in to.split('/').filter(|p| !p.is_empty()) {
                if self.resolve(if above.is_empty() { "/" } else { &above })?.oid == oid {
                    return Err("cannot move a folder into itself");
                }
                above.push('/');
                above.push_str(part);
            }
        }
        if let Lookup::Present(found) = self.dir_lookup(dir.oid, leaf.as_bytes())? {
            let same = found.child == oid && dir.oid == old_dir.oid && leaf == old_leaf;
            return if same { Ok(()) } else { Err("that name is taken") };
        }
        let (kind, size) = self.read_inode(oid)?;
        if !self.tree_delete((old_dir.oid, entry.at))? {
            return Err("damaged DerpFS volume (missing item)");
        }
        // looked up again: the old entry's probe slot may be free now
        let Lookup::Missing(free) = self.dir_lookup(dir.oid, leaf.as_bytes())? else {
            return Err("that name is taken");
        };
        self.put_entry(dir.oid, leaf, kind, oid, free)?;
        self.put_inode(oid, kind, size, dir.oid)
    }
}
