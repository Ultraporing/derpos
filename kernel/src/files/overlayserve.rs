//! The requests of a Windows program that the overlay (`overlay.rs`) answers: reads see its layers over the volume,
//! changes that the write limit (`winscope.rs`) does not let onto the volume go into them. What the overlay has no
//! say in is left to the usual path, with its usual errors.

use super::Files;
use super::overlay::{Overlay, View, volume_spot};
use super::route::Spot;
use super::winscope::REFUSED_SCOPE;
use crate::block::Result;
use crate::fs::Kind;
use crate::process::{Request, Response, encode_listing};
use alloc::vec::Vec;

/// The index of a layer in `Overlay::layers`: shared by the installation, or the program's own.
const SHARED: usize = 0;
const OWN: usize = 1;

/// One changed path: its overlay (if the store keeps one for it), the layer a change goes to, and what the write
/// limit said.
struct Change {
    overlay: Option<Overlay>,
    layer: usize,
    refused: bool,
}

impl Files {
    /// `None`: not the overlay's business, serve the request as usual.
    pub fn overlaid(&mut self, program: &str, request: &Request) -> Option<Response> {
        match request {
            Request::Load(path) | Request::Exec(path) => self.overlaid_read(program, path, None),
            Request::ReadAt(path, offset, length) => self.overlaid_read(program, path, Some((*offset, *length))),
            Request::Stat(path) => {
                let o = self.overlay_for(program, path)?;
                match self.overlay_view(&o, &o.parts) {
                    View::Volume => None,
                    View::Stored(_, entry) => Some(Ok(entry.size.to_le_bytes().to_vec())),
                    View::Gone => Some(Err("not found")),
                }
            }
            Request::InOverlay(path) => {
                let o = self.overlay_for(program, path)?;
                Some(Ok(alloc::vec![matches!(self.overlay_view(&o, &o.parts), View::Stored(..)) as u8]))
            }
            Request::List(path) => {
                let o = self.overlay_for(program, path)?;
                Some(self.overlay_list(&o, &o.parts).map(|entries| encode_listing(&entries)))
            }
            _ => self.overlaid_change(program, request),
        }
    }

    fn overlaid_read(&mut self, program: &str, path: &str, range: Option<(u64, usize)>) -> Option<Response> {
        // the system's own DLLs and manifests are read from the volume, never from a layer
        if path.starts_with("/@windows/") || path.starts_with("/@syswow64/") || path.starts_with("/@winsxs/") {
            return None;
        }
        let o = self.overlay_for(program, path)?;
        let at = match self.overlay_view(&o, &o.parts) {
            View::Volume => return None,
            View::Gone => return Some(Err("not found")),
            View::Stored(at, _) => at,
        };
        Some(self.fs_on(&at).and_then(|mut fs| match range {
            None => fs.read_file(&at.path),
            Some((offset, length)) => {
                let mut buffer = crate::mem::file_buffer(length)?;
                let n = fs.read_at(&at.path, offset, &mut buffer)?;
                buffer.truncate(n);
                Ok(buffer)
            }
        }))
    }

    /// The write limit's verdict for `path` and where a change of it would be kept. `None`: another error, which the
    /// usual path reports.
    fn judge(&mut self, program: &str, path: &str) -> Option<Change> {
        let refused = match self.program_may_write(program, path) {
            Ok(()) => None,
            Err(e) if e == REFUSED_SCOPE => Some(true),
            Err("read-only filesystem") => Some(false),
            Err(_) => return None,
        };
        // what is closed to programs stays closed
        let spot = self.spot(path).ok()?;
        self.keep_private(&spot).ok()?;
        let overlay = self.overlay_for(program, path);
        let layer = if refused == Some(true) { OWN } else { SHARED };
        Some(Change { overlay, layer, refused: refused.is_some() })
    }

    /// Must a change go into the store, although the volume would take it: the store has the path, or its folder is
    /// only there (or deleted)?
    fn touched(&mut self, o: &Overlay) -> bool {
        if !matches!(self.overlay_view(o, &o.parts), View::Volume) {
            return true;
        }
        let Some((_, parent)) = o.parts.split_last() else { return false };
        match self.overlay_view(o, parent) {
            View::Volume => false,
            View::Gone => true,
            View::Stored(..) => {
                let spot = volume_spot(o, parent);
                self.fs_on(&spot).is_ok_and(|mut fs| fs.list(&spot.path).is_err())
            }
        }
    }

    fn overlaid_change(&mut self, program: &str, request: &Request) -> Option<Response> {
        let paths = request.changes();
        let mut changes = Vec::new();
        for path in &paths {
            changes.push(self.judge(program, path)?);
        }
        let mut needed = false;
        for change in &changes {
            // a refused path the store cannot keep is refused as ever
            if change.refused && change.overlay.is_none() {
                return None;
            }
            needed |= change.refused || change.overlay.as_ref().is_some_and(|o| self.touched(o));
        }
        if !needed {
            return None;
        }
        let done = match request {
            Request::Rename(from, _) => self.overlay_rename(from, &changes),
            Request::Copy(from, _) => self.overlay_copy(program, from, &changes[0]),
            _ => self.overlay_change(request, &changes[0]),
        };
        Some(done.map(|()| Vec::new()))
    }

    fn overlay_change(&mut self, request: &Request, change: &Change) -> Result<()> {
        let o = change.overlay.as_ref().ok_or("read-only filesystem")?;
        let found = self.overlay_stat(o, &o.parts);
        let folder = found.as_ref().is_some_and(|e| matches!(e.kind, Kind::Directory));
        match request {
            Request::MayWrite(_) => {
                let parent = &o.parts[..o.parts.len().saturating_sub(1)];
                match parent.is_empty() || self.overlay_stat(o, parent).is_some() {
                    true => Ok(()),
                    false => Err("not found"),
                }
            }
            Request::Store(_, data) => {
                if folder {
                    return Err("this is a folder");
                }
                let at = self.overlay_target(o, change.layer, &o.parts)?;
                self.charge_growth(&at, data.len() as u64)?;
                self.fs_on(&at)?.write_file(&at.path, data)
            }
            Request::WriteAt(_, offset, data) => {
                let at = self.copy_up(o, change.layer)?;
                self.charge_growth(&at, offset.saturating_add(data.len() as u64))?;
                self.fs_on(&at)?.write_at(&at.path, *offset, data)
            }
            Request::SetLen(_, length) => {
                let at = self.copy_up(o, change.layer)?;
                self.charge_growth(&at, *length)?;
                self.fs_on(&at)?.set_len(&at.path, *length)
            }
            Request::Mkdir(_) => {
                if found.is_some() || o.parts.is_empty() {
                    return Err("already exists");
                }
                let at = self.overlay_target(o, change.layer, &o.parts)?;
                self.fs_on(&at)?.mkdir(&at.path)
            }
            Request::Remove(_) => self.overlay_remove(o, change.layer, &o.parts),
            _ => Err("read-only filesystem"),
        }
    }

    /// Counts what the file at `at` of the store grows by when it gets `length` bytes.
    fn charge_growth(&mut self, at: &Spot, length: u64) -> Result<()> {
        let size = self.fs_on(at).ok().and_then(|mut fs| fs.stat(&at.path).ok()).map_or(0, |e| e.size);
        self.overlay_charge(&at.id, length.saturating_sub(size), 0)
    }

    /// The file in `layer`, filled with what the program sees there now.
    fn copy_up(&mut self, o: &Overlay, layer: usize) -> Result<Spot> {
        let source = match self.overlay_view(o, &o.parts) {
            View::Gone => return Err("not found"),
            View::Volume => volume_spot(o, &o.parts),
            View::Stored(at, _) => at,
        };
        let target = self.overlay_target(o, layer, &o.parts)?;
        if source.id != target.id || source.path != target.path {
            self.copy_into_store(&source, &target, true)?;
        }
        Ok(target)
    }

    /// `copy_file` into the store, which is closed to the program that asked; the caller checked the source.
    fn copy_into_store(&mut self, from: &Spot, to: &Spot, charged: bool) -> Result<()> {
        if !self.in_store(from) {
            let resolved = self.resolve(from)?;
            self.keep_private(&resolved)?;
        }
        let size = self.fs_on(from)?.stat(&from.path)?.size;
        self.overlay_charge(&to.id, if charged { size } else { 0 }, 0)?;
        let before = core::mem::replace(&mut self.program, false);
        let done = self.copy_file(from, to);
        self.program = before;
        done
    }

    /// Files only: a folder is copied by the program, as between two volumes.
    fn overlay_rename(&mut self, from: &str, changes: &[Change]) -> Result<()> {
        let [from_change, to_change] = changes else { return Err("read-only filesystem") };
        let (Some(a), Some(b)) = (&from_change.overlay, &to_change.overlay) else {
            return Err("cannot move between volumes");
        };
        if a.spot.id != b.spot.id {
            return Err("cannot move between volumes");
        }
        let entry = self.overlay_stat(a, &a.parts).ok_or("not found")?;
        if matches!(entry.kind, Kind::Directory) {
            return Err("cannot move between volumes");
        }
        let same = a.parts.len() == b.parts.len()
            && a.parts.iter().zip(&b.parts).all(|(x, y)| super::winscope::same_name(x, y));
        if same {
            return self.spot(from).map(|_| ()); // another spelling of the same file
        }
        if self.overlay_stat(b, &b.parts).is_some() {
            return Err("file exists");
        }
        let source = match self.overlay_view(a, &a.parts) {
            View::Stored(at, _) => at,
            _ => volume_spot(a, &a.parts),
        };
        let target = self.overlay_target(b, to_change.layer, &b.parts)?;
        // a file of the layer that may change moves within the store (the old one goes): not charged again
        let layer = a.layers[from_change.layer].path.as_str();
        let moves = source.id == target.id && source.path.strip_prefix(layer).is_some_and(|r| r.starts_with('/'));
        self.copy_into_store(&source, &target, !moves)?;
        self.overlay_remove(a, from_change.layer, &a.parts)
    }

    fn overlay_copy(&mut self, program: &str, from: &str, change: &Change) -> Result<()> {
        let o = change.overlay.as_ref().ok_or("read-only filesystem")?;
        if self.overlay_stat(o, &o.parts).is_some() {
            return Err("file exists");
        }
        let source = match self.overlay_for(program, from) {
            Some(a) => match self.overlay_view(&a, &a.parts) {
                View::Gone => return Err("not found"),
                View::Stored(at, _) => at,
                View::Volume => volume_spot(&a, &a.parts),
            },
            None => self.spot(from)?,
        };
        let target = self.overlay_target(o, change.layer, &o.parts)?;
        self.copy_into_store(&source, &target, true)
    }
}
