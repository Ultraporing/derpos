//! Paths of programs that name a volume: `/@d0p2/Users/x` is `/Users/x` on the mounted volume `d0p2` (#74). The
//! Windows layer of a program writes such paths for drive letters other than its own (it knows the letters of the
//! installation it runs under, see `installs.rs`). Only a volume that is mounted on this console can be named.

use super::Files;
use alloc::string::String;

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

impl Files {
    /// Whether two paths of a program name the same place: 2 the same spelling, 1 another spelling (case), 0 not.
    pub fn same_place(&mut self, a: &str, b: &str) -> u8 {
        let current = self.mounted_volume.as_ref().map(|(m, _)| m.clone());
        let place = |files: &Files, path: &str| match split_volume(path) {
            Some((id, rest)) => (Some(String::from(id)), files.absolute(&rest)),
            None => (current.clone(), files.absolute(path)),
        };
        let (a, b) = (place(self, a), place(self, b));
        let lower = |p: &str| p.chars().flat_map(char::to_lowercase).collect::<String>();
        match (a.0 == b.0, a.1 == b.1) {
            (true, true) => 2,
            (true, false) if lower(&a.1) == lower(&b.1) => 1,
            _ => 0,
        }
    }

    /// Copies a file to a name that is not taken, also from one volume to another.
    pub fn copy_routed(&mut self, from: &str, to: &str) -> crate::block::Result<()> {
        match (split_volume(from), split_volume(to)) {
            (None, None) => self.copy_any(from, to),
            (Some((a, from)), Some((b, to))) if a == b => {
                self.on_volume(a, |f| f.copy_any(&from, &to)).unwrap_or(Err("that volume is not mounted"))
            }
            (source, target) => {
                let data = match source {
                    Some((id, path)) => {
                        self.on_volume(id, |f| f.read(&path)).unwrap_or(Err("that volume is not mounted"))
                    }
                    None => self.read(from),
                }?;
                match target {
                    Some((id, path)) => {
                        self.on_volume(id, |f| f.write(&path, &data)).unwrap_or(Err("that volume is not mounted"))
                    }
                    None => self.write(to, &data),
                }
            }
        }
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
