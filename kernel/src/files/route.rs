//! Paths of programs that name a volume: `/@d0p2/Users/x` is `/Users/x` on the mounted volume `d0p2` (#74). The
//! Windows layer of a program writes such paths for drive letters other than its own (it knows the letters of the
//! installation it runs under, see `installs.rs`). Only a volume that is mounted on this console can be named.

use super::Files;
use crate::block::Result;
use crate::fs::Kind;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// How much `copy_routed` moves at a time.
const COPY_CHUNK: usize = 1 << 20;

/// The volume id and the path on it, if `path` starts with `/@<id>/` (or is exactly `/@<id>`).
pub fn split_volume(path: &str) -> Option<(&str, String)> {
    let rest = path.strip_prefix("/@")?;
    let (id, tail) = rest.split_once('/').unwrap_or((rest, ""));
    let valid = id.starts_with('d') && id.len() <= 12 && id.bytes().all(|b| b.is_ascii_alphanumeric());
    valid.then(|| (id, alloc::format!("/{tail}")))
}

/// The path of `rest` on volume `id`, as `split_volume` takes it apart.
pub fn volume_path(id: &str, rest: &str) -> String {
    alloc::format!("/@{id}/{}", rest.trim_start_matches('/'))
}

/// How two names on one volume relate: 2 the same spelling, 1 the same up to case (on a volume that folds case), 0 not.
pub fn names_match(case_sensitive: bool, a: &str, b: &str) -> u8 {
    let lower = |p: &str| p.chars().flat_map(char::to_lowercase).collect::<String>();
    match (a == b, case_sensitive) {
        (true, _) => 2,
        (false, false) if lower(a) == lower(b) => 1,
        _ => 0,
    }
}

impl Files {
    /// Whether two paths of a program name the same place: 2 the same spelling, 1 another spelling (case), 0 not.
    pub fn same_place(&mut self, a: &str, b: &str) -> u8 {
        let current = self.mounted_volume.as_ref().map(|(m, _)| m.clone());
        let place = |files: &Files, path: &str| match split_volume(path) {
            Some((id, rest)) => (Some(String::from(id)), files.absolute(&rest)),
            None => (current.clone(), files.absolute(path)),
        };
        let (a, b) = (place(self, a), place(self, b));
        if a.0 != b.0 {
            return 0;
        }
        if a.1 == b.1 {
            return 2;
        }
        // only a volume that folds case sees two spellings as one place: ask its file system
        let ask = |files: &mut Files| files.fs().map(|fs| !fs.case_sensitive()).unwrap_or(true);
        let folds = match &a.0 {
            Some(id) => self.on_volume(id, ask).unwrap_or(true),
            None => ask(self),
        };
        names_match(!folds, &a.1, &b.1)
    }

    /// Follows symbolic links in an absolute path; the path itself if there are none
    /// (or the part that cannot be looked up: the caller's error stands).
    pub(super) fn resolve(&mut self, path: &str) -> Result<String> {
        let mut path = String::from(path);
        if !self.fs()?.links() {
            return Ok(path); // no listing of every folder on the way, for every piece of a file read
        }
        'again: for _ in 0..16 {
            let parts: Vec<String> = path.split('/').filter(|p| !p.is_empty()).map(String::from).collect();
            let mut prefix = String::new();
            for (i, part) in parts.iter().enumerate() {
                let next = format!("{prefix}/{part}");
                // one name at a time: a listing would read every inode of the folder, for every piece of a file
                let Ok(entry) = self.fs()?.stat(&next) else { return Ok(path) };
                match entry.kind {
                    Kind::Symlink(target) if !target.is_empty() => {
                        let base = if target.starts_with('/') { target } else { format!("{prefix}/{target}") };
                        path = self.absolute(&format!("{base}/{}", parts[i + 1..].join("/")));
                        continue 'again;
                    }
                    _ => {}
                }
                prefix = next;
            }
            return Ok(path);
        }
        Err("too many levels of symbolic links")
    }

    /// Runs `f` on the volume a path names (`/@<id>/...`), else on the current one.
    fn at_path<R>(&mut self, path: &str, f: impl FnOnce(&mut Files, &str) -> Result<R>) -> Result<R> {
        match split_volume(path) {
            None => f(self, path),
            Some((id, rest)) => self.on_volume(id, |v| f(v, &rest)).unwrap_or(Err("that volume is not mounted")),
        }
    }

    /// Copies a file to a name that is not taken, also from one volume to another. Where both file systems reach
    /// into files it goes block by block, so that a big file need not fit in memory.
    pub fn copy_routed(&mut self, from: &str, to: &str) -> Result<()> {
        if self.at_path(to, |f, p| Ok(f.exists(p)))? {
            return Err("the target exists");
        }
        let (size, mut chunked) = self.at_path(from, |f, p| Ok((f.stat(p)?.size, f.fs()?.ranges())))?;
        chunked &= self.at_path(to, |f, _| Ok(f.fs()?.ranges()))?;
        if !chunked || size <= COPY_CHUNK as u64 {
            let data = self.at_path(from, |f, p| f.read(p))?;
            return self.at_path(to, |f, p| f.write(p, &data));
        }
        self.at_path(to, |f, p| f.write(p, &[]))?;
        let mut block = alloc::vec![0u8; COPY_CHUNK];
        let mut at = 0;
        while at < size {
            let n = self.at_path(from, |f, p| f.read_at(p, at, &mut block))?;
            if n == 0 {
                return Err("the file ended early");
            }
            self.at_path(to, |f, p| f.write_at(p, at, &block[..n]))?;
            at += n as u64;
        }
        Ok(())
    }

    /// Runs `f` with volume `id` as the current one, then puts the previous current volume back. `None` if that
    /// volume is not mounted here (or its medium is gone). Nothing is read from or written to a disk by the switch.
    pub fn on_volume<R>(&mut self, id: &str, f: impl FnOnce(&mut Files) -> R) -> Option<R> {
        let back = self.mounted_volume.as_ref().map(|(m, _)| m.clone());
        if back.as_deref() == Some(id) {
            return Some(f(self));
        }
        if !self.is_mounted(id) {
            // a drive of the program's installation that nothing mounted yet: read-only, like every foreign volume
            crate::session::require(crate::session::Right::Mount).ok()?;
            self.sync_volumes();
            self.hold_current().ok()?;
            if self.mount_volume(id, false).is_err() {
                self.promote();
                return None;
            }
        } else {
            self.switch_any(id)?;
        }
        let result = f(self);
        if let Some(back) = back {
            self.switch_any(&back);
        }
        Some(result)
    }

    /// Makes the held volume `id` current whatever its writability; the current one goes to the background.
    fn switch_any(&mut self, id: &str) -> Option<()> {
        let at = self.held.iter().position(|h| h.id() == id)?;
        if self.held[at].is_stale() {
            return None;
        }
        let h = self.held.remove(at);
        if let Some(current) = self.take_current() {
            self.held.push(current);
        }
        self.put_current(h);
        Some(())
    }
}

pub fn selftest() -> bool {
    split_volume("/@d0p2/Users/x") == Some(("d0p2", String::from("/Users/x")))
        && split_volume("/@d1p1") == Some(("d1p1", String::from("/")))
        && split_volume("/@x/a").is_none()
        && split_volume("/@d0p2\\a/b").is_none()
        && split_volume("/home/@d0p1").is_none()
        && split_volume("/@/a").is_none()
        && volume_path("d0p2", "/a/b") == "/@d0p2/a/b"
}
