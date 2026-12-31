//! DerpOS's own `/bin/sh` for Linux programs (`system()`, `popen()`, scripts, debuggers): dash, which the kernel
//! holds in itself (userland/dash, kernel/build.rs). A `/bin/sh` of the volume or system a program runs on goes first.

use super::request::{Request, Response, encode_listing};
use alloc::string::String;
use alloc::vec::Vec;

static SH: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/binsh.elf"));

/// What a request asks about, if it is something this shell stands in for.
pub(super) enum Stands {
    Program,
    /// The listing of `/bin`.
    Folder,
}

/// The shell, if `path` names it and this kernel has one.
pub fn program(path: &str) -> Option<&'static [u8]> {
    let named = crate::files::mounttab::normalize(&alloc::format!("/{path}")) == "/bin/sh";
    (named && !SH.is_empty()).then_some(SH)
}

/// Is `path` the folder that holds it?
pub(super) fn folder(path: &str) -> bool {
    !SH.is_empty() && crate::files::mounttab::normalize(&alloc::format!("/{path}")) == "/bin"
}

pub(super) fn stands(request: &Request) -> Option<Stands> {
    match request {
        Request::Load(p) | Request::Exec(p) | Request::Stat(p) | Request::ReadAt(p, ..) => {
            program(p).map(|_| Stands::Program)
        }
        Request::List(p) => folder(p).then_some(Stands::Folder),
        _ => None,
    }
}

/// The answer to `request`, whose volume said `response`.
pub(super) fn answer(what: Stands, request: (bool, u64, usize), response: Response) -> Response {
    let (stat, offset, length) = request;
    match (what, response) {
        (Stands::Program, Err("not found")) if stat => Ok((SH.len() as u64).to_le_bytes().to_vec()),
        (Stands::Program, Err("not found")) => {
            let from = usize::try_from(offset).unwrap_or(usize::MAX).min(SH.len());
            Ok(SH[from..from + length.min(SH.len() - from)].to_vec())
        }
        (Stands::Folder, Ok(listing)) => Ok(with_shell(listing)),
        (Stands::Folder, Err("not found")) => Ok(with_shell(Vec::new())),
        (_, response) => response,
    }
}

/// What `answer` needs of a request: whether it is `Stat`, and the part that is read.
pub(super) fn part(request: &Request) -> (bool, u64, usize) {
    match request {
        Request::Stat(_) => (true, 0, 0),
        Request::ReadAt(_, offset, length) => (false, *offset, *length),
        _ => (false, 0, usize::MAX),
    }
}

/// The listing with `sh` in it, unless the folder has one.
fn with_shell(mut listing: Vec<u8>) -> Vec<u8> {
    let mut at = 0;
    while at + 11 <= listing.len() {
        let length = u16::from_le_bytes([listing[at + 9], listing[at + 10]]) as usize;
        if listing.get(at + 11..at + 11 + length).is_some_and(|name| name.eq_ignore_ascii_case(b"sh")) {
            return listing;
        }
        at += 11 + length;
    }
    let entry = crate::fs::DirEntry { name: String::from("sh"), kind: crate::fs::Kind::File, size: SH.len() as u64 };
    listing.extend(encode_listing(&[entry]));
    listing
}
