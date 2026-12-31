//! `/tmp` and `/var/tmp` of a `linux` run, held in memory: the system's volume is read-only, and programs need a place
//! for temporary files. It is private to the run and gone when it ends. The sizes are bounded by the RAM (`limits`), as
//! the programs are not trusted with the kernel's memory.

use crate::limits;
use crate::process::{self, Request, Response};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

const MISSING: &str = "not found";
const FULL: &str = "no space left";
const EXISTS: &str = "file exists";

#[derive(Default)]
pub(super) struct Tmp {
    /// By normalized path; None: a folder.
    nodes: BTreeMap<String, Option<Vec<u8>>>,
    used: usize,
}

/// Does the normalized `path` lie in a temporary folder (the folder itself included)?
pub(super) fn covers(path: &str) -> bool {
    ["/tmp", "/var/tmp"]
        .iter()
        .any(|top| path.strip_prefix(top).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')))
}

fn is_top(path: &str) -> bool {
    path == "/tmp" || path == "/var/tmp"
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("/", |(parent, _)| parent)
}

impl Tmp {
    fn folder(&self, path: &str) -> bool {
        is_top(path) || matches!(self.nodes.get(path), Some(None))
    }

    fn file(&self, path: &str) -> Result<&Vec<u8>, &'static str> {
        self.nodes.get(path).and_then(Option::as_ref).ok_or(MISSING)
    }

    fn empty(&self, folder: &str) -> bool {
        !self.nodes.keys().any(|k| parent(k) == folder)
    }

    /// Makes the file at `path` if it can be there, and sets its length to what `length` makes of the present one.
    fn resize(&mut self, path: &str, length: impl FnOnce(usize) -> usize) -> Result<&mut Vec<u8>, &'static str> {
        if !self.nodes.contains_key(path) {
            if !self.folder(parent(path)) {
                return Err(MISSING);
            }
            if self.nodes.len() >= limits::tmp_nodes() {
                return Err(FULL);
            }
        }
        let have = match self.nodes.get(path) {
            Some(Some(data)) => data.len(),
            Some(None) => return Err("is a directory"),
            None if is_top(path) => return Err("is a directory"),
            None => 0,
        };
        let want = length(have);
        let used = (self.used - have).checked_add(want).filter(|&u| u <= limits::tmp_bytes()).ok_or(FULL)?;
        // the files lie in the kernel's heap: its reserve stays
        if want.saturating_sub(have) > crate::mem::spare() {
            return Err(FULL);
        }
        let data = self.nodes.entry(path.into()).or_insert_with(|| Some(Vec::new()));
        let data = data.as_mut().ok_or("is a directory")?;
        data.try_reserve(want.saturating_sub(data.len())).map_err(|_| FULL)?;
        data.resize(want, 0);
        self.used = used;
        Ok(data)
    }

    fn remove(&mut self, path: &str) -> Result<(), &'static str> {
        if self.folder(path) && !self.empty(path) {
            return Err("directory not empty");
        }
        let gone = self.nodes.remove(path).ok_or(MISSING)?;
        self.used -= gone.map_or(0, |d| d.len());
        Ok(())
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), &'static str> {
        if !self.nodes.contains_key(from) || !self.folder(parent(to)) {
            return Err(MISSING);
        }
        let inside = |path: &str| path.strip_prefix(from).is_some_and(|r| r.starts_with('/'));
        if from == to {
            return Ok(());
        }
        if inside(to) || self.folder(to) && !self.empty(to) {
            return Err("directory not empty");
        }
        if let Some(Some(old)) = self.nodes.remove(to) {
            self.used -= old.len();
        }
        let moved: Vec<String> = self.nodes.keys().filter(|k| *k == from || inside(k)).cloned().collect();
        for key in moved {
            if let Some(node) = self.nodes.remove(&key) {
                self.nodes.insert([to, &key[from.len()..]].concat(), node);
            }
        }
        Ok(())
    }

    /// Answers a request whose paths are all in a temporary folder.
    pub(super) fn answer(&mut self, request: Request) -> Response {
        let done = |()| Vec::new();
        match request {
            Request::Load(p) | Request::Exec(p) => crate::mem::copy(self.file(&p)?),
            Request::Store(p, data) => {
                let target = self.resize(&p, |_| data.len())?;
                target.copy_from_slice(&data);
                Ok(Vec::new())
            }
            Request::Space(_) => {
                let total = (limits::tmp_bytes() / 4096) as u64;
                let free = total.saturating_sub(self.used.div_ceil(4096) as u64).min(crate::mem::spare() as u64 / 4096);
                let space = Some(crate::fs::Space { block: 4096, total, free });
                Ok(process::encode_space(&crate::files::space::VolumeSpace { kind: "tmpfs", writable: true, space }))
            }
            Request::List(p) => {
                if !self.folder(&p) {
                    return Err(MISSING);
                }
                let entries: Vec<crate::fs::DirEntry> = self
                    .nodes
                    .iter()
                    .filter(|(k, _)| parent(k) == p)
                    .map(|(k, node)| crate::fs::DirEntry {
                        name: k.rsplit('/').next().unwrap_or("").into(),
                        kind: match node {
                            Some(_) => crate::fs::Kind::File,
                            None => crate::fs::Kind::Directory,
                        },
                        size: node.as_ref().map_or(0, |d| d.len() as u64),
                    })
                    .collect();
                Ok(process::encode_listing(&entries))
            }
            Request::Stat(p) if self.folder(&p) => Ok(0u64.to_le_bytes().to_vec()),
            Request::Stat(p) => self.file(&p).map(|d| (d.len() as u64).to_le_bytes().to_vec()),
            Request::ReadAt(p, offset, length) => self.file(&p).and_then(|d| {
                let from = d.len().min(usize::try_from(offset).unwrap_or(usize::MAX));
                crate::mem::copy(&d[from..d.len().min(from.saturating_add(length))])
            }),
            Request::WriteAt(p, offset, data) => {
                let end = usize::try_from(offset).ok().and_then(|o| o.checked_add(data.len())).ok_or(FULL)?;
                let target = self.resize(&p, |have| have.max(end))?;
                target[end - data.len()..end].copy_from_slice(&data);
                Ok(Vec::new())
            }
            Request::SetLen(p, length) => {
                let length = usize::try_from(length).map_err(|_| FULL)?;
                self.resize(&p, |_| length).map(|_| Vec::new())
            }
            Request::Mkdir(p) => {
                if self.folder(&p) || self.nodes.contains_key(&p) {
                    Err(EXISTS)
                } else if !self.folder(parent(&p)) {
                    Err(MISSING)
                } else if self.nodes.len() >= limits::tmp_nodes() {
                    Err(FULL)
                } else {
                    self.nodes.insert(p, None);
                    Ok(Vec::new())
                }
            }
            Request::Remove(p) => self.remove(&p).map(done),
            Request::Rename(from, to) => self.rename(&from, &to).map(done),
            Request::Same(a, b) => Ok(alloc::vec![if a == b { 2 } else { 0 }]),
            Request::Copy(from, to) => {
                let data = crate::mem::copy(self.file(&from)?)?;
                if self.nodes.contains_key(&to) {
                    return Err(EXISTS);
                }
                self.resize(&to, |_| data.len())?.copy_from_slice(&data);
                Ok(Vec::new())
            }
            Request::MayWrite(_) => Ok(Vec::new()),
            Request::InOverlay(_) => Ok(alloc::vec![0]),
            Request::Link(_)
            | Request::Installation
            | Request::Mounts(_)
            | Request::Guarded(..)
            | Request::Background => Err(MISSING),
        }
    }
}
