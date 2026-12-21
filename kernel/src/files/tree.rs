//! Whole trees: copy, move, remove, find and measure (`cp -r`, `mv`, `rm -r`, `find`, `du` and the explorer).

use super::Files;
use crate::block::Result;
use crate::fs::Kind;
use crate::println;
use alloc::format;

impl Files {
    /// Removes a file, or a folder with everything in it.
    pub fn remove_all(&mut self, path: &str) -> Result<()> {
        let path = self.absolute(path);
        if path == "/" {
            return Err("refusing to remove the root");
        }
        self.guard(&path, true)?;
        self.remove_tree(&path)
    }

    /// Copies a file or a folder to a name that is not taken.
    pub fn copy_any(&mut self, from: &str, to: &str) -> Result<()> {
        let (from, to) = (self.absolute(from), self.absolute(to));
        if from == to || to.starts_with(&format!("{}/", from.trim_end_matches('/'))) {
            return Err("cannot copy onto itself or into itself");
        }
        if self.exists(&to) {
            return Err("the target exists");
        }
        self.guard(&to, false)?;
        if self.is_dir(&from) {
            self.copy_tree(&from, &to)
        } else {
            let data = self.read_abs(&from)?;
            self.fs()?.write_file(&to, &data)
        }
    }

    /// Moves a file or folder to a name that is not taken: renamed where the file system can, else copied,
    /// checked, then removed.
    pub fn move_any(&mut self, from: &str, to: &str) -> Result<()> {
        let (from, to) = (self.absolute(from), self.absolute(to));
        let inside = to.starts_with(&format!("{}/", from.trim_end_matches('/')));
        self.guard(&from, true)?;
        self.guard(&to, false)?;
        if from != "/" && !inside && self.fs()?.rename(&from, &to)? {
            return Ok(());
        }
        let file = !self.is_dir(&from);
        self.copy_any(&from, &to)?;
        if file && self.read_abs(&to)? != self.read_abs(&from)? {
            return Err("the copy does not match, the original is kept");
        }
        self.remove_all(&from)
    }

    pub fn exists(&mut self, path: &str) -> bool {
        let path = self.absolute(path);
        self.fs().is_ok_and(|mut fs| fs.stat(&path).is_ok())
            || self.is_dir(&path)
            || self.fs().is_ok_and(|mut fs| fs.read_file(&path).is_ok())
    }

    pub(super) fn is_dir(&mut self, path: &str) -> bool {
        self.fs().is_ok_and(|mut fs| fs.list(path).is_ok())
    }

    /// Prints the paths below `dir` whose names contain `pattern`.
    pub(super) fn find(&mut self, dir: &str, pattern: &str, found: &mut u32, depth: u32) -> Result<()> {
        if depth > 32 || *found >= 5000 {
            return Ok(());
        }
        for entry in self.list_dir(dir)?.into_iter().filter(|e| e.name != "." && e.name != "..") {
            let path = format!("{}/{}", dir.trim_end_matches('/'), entry.name);
            if pattern.is_empty() || entry.name.to_lowercase().contains(pattern) {
                println!("{path}");
                *found += 1;
            }
            if matches!(entry.kind, Kind::Directory) {
                self.find(&path, pattern, found, depth + 1)?;
            }
        }
        Ok(())
    }

    pub(super) fn measure(
        &mut self,
        path: &str,
        bytes: &mut u64,
        files: &mut u64,
        folders: &mut u64,
        depth: u32,
    ) -> Result<()> {
        if depth > 32 {
            return Ok(());
        }
        for entry in self.list_dir(path)?.into_iter().filter(|e| e.name != "." && e.name != "..") {
            match entry.kind {
                Kind::Directory => {
                    *folders += 1;
                    self.measure(
                        &format!("{}/{}", path.trim_end_matches('/'), entry.name),
                        bytes,
                        files,
                        folders,
                        depth + 1,
                    )?;
                }
                Kind::File => {
                    *files += 1;
                    *bytes += entry.size;
                }
                Kind::Symlink(_) => {}
            }
        }
        Ok(())
    }

    /// Copies a folder with everything in it. Links are skipped.
    pub(super) fn copy_tree(&mut self, from: &str, to: &str) -> Result<()> {
        if !self.is_dir(to) {
            self.fs()?.mkdir(to)?;
        }
        for entry in self.list_dir(from)?.into_iter().filter(|e| e.name != "." && e.name != "..") {
            let (source, target) = (
                format!("{}/{}", from.trim_end_matches('/'), entry.name),
                format!("{}/{}", to.trim_end_matches('/'), entry.name),
            );
            match entry.kind {
                Kind::Directory => self.copy_tree(&source, &target)?,
                Kind::File => {
                    let data = self.read_abs(&source)?;
                    self.guard(&target, false)?;
                    self.fs()?.write_file(&target, &data)?;
                }
                Kind::Symlink(_) => println!("skipping the link {source}"),
            }
        }
        Ok(())
    }

    /// Removes a file, or a folder with everything in it. Links are removed, not followed.
    pub(super) fn remove_tree(&mut self, path: &str) -> Result<()> {
        // a link to a folder is removed itself: its target is not touched
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let parent = if parent.is_empty() { "/" } else { parent };
        let is_link = self.list_dir(parent)?.iter().any(|e| e.name == name && matches!(e.kind, Kind::Symlink(_)));
        if !is_link && self.list_dir(path).is_ok() {
            for entry in self.list_dir(path)?.into_iter().filter(|e| e.name != "." && e.name != "..") {
                let child = format!("{}/{}", path.trim_end_matches('/'), entry.name);
                match entry.kind {
                    Kind::Directory => self.remove_tree(&child)?,
                    _ => self.fs()?.remove(&child)?,
                }
            }
        }
        self.fs()?.remove(path)
    }
}
