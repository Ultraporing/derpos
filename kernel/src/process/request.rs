//! What a program asks of the thread that owns the volume.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

/// What the program asks of the thread that owns the volume.
pub enum Request {
    Load(String),
    /// A program or script interpreter that `execve` is about to run: as `Load`, but `linux` refuses what is not its own.
    Exec(String),
    Store(String, Vec<u8>),
    /// A directory: the answer is made by `encode_listing`.
    List(String),
    /// Removes a file or an empty folder.
    Remove(String),
    Mkdir(String),
    Rename(String, String),
    /// The size of a file, 8 bytes little endian.
    Stat(String),
    /// Where a symbolic link points.
    Link(String),
    /// The size of the volume of a path, for statfs (process/statfs.rs).
    Space(String),
    /// The mounted volumes as /proc/mounts (false) or /proc/self/mountinfo (true) lists them.
    Mounts(bool),
    /// `length` bytes at an offset (fewer at the end of the file).
    ReadAt(String, u64, usize),
    /// Writes into the file at an offset, which grows if needed.
    WriteAt(String, u64, Vec<u8>),
    /// Cuts the file or extends it with zeros.
    SetLen(String, u64),
    /// Whether two paths name the same place (1 byte, `Files::same_place`).
    Same(String, String),
    /// Copies a file to a name that is not taken.
    Copy(String, String),
    /// May the program change the file at this path? Asked when it opens one for writing (`files/winscope.rs`).
    MayWrite(String),
    /// Is what the program sees at this path kept in the write overlay (`files/overlay.rs`)? 1 byte.
    InOverlay(String),
    /// A request of a Windows program that changes something, with the program's file: refused outside its folders.
    Guarded(String, Box<Request>),
    /// The installation the program runs under, as text (`files/installs.rs`): drive letters, system folder, profile.
    Installation,
    /// Not a file request: a program in the background waits for one, to be served by the shell that runs the program
    /// in the foreground (`serve_background`).
    Background,
}

impl Request {
    /// The paths this request would change (none for one that only reads).
    pub fn changes(&self) -> Vec<&str> {
        match self {
            Request::Store(path, _)
            | Request::Remove(path)
            | Request::Mkdir(path)
            | Request::WriteAt(path, ..)
            | Request::SetLen(path, _)
            | Request::MayWrite(path)
            | Request::Copy(_, path) => alloc::vec![path.as_str()],
            Request::Rename(from, to) => alloc::vec![from.as_str(), to.as_str()],
            _ => Vec::new(),
        }
    }

    /// Every path the request names, to be put somewhere else (`linux`).
    pub fn paths_mut(&mut self) -> Vec<&mut String> {
        match self {
            Request::Load(path)
            | Request::Exec(path)
            | Request::Store(path, _)
            | Request::List(path)
            | Request::Remove(path)
            | Request::Mkdir(path)
            | Request::Stat(path)
            | Request::Link(path)
            | Request::Space(path)
            | Request::ReadAt(path, ..)
            | Request::WriteAt(path, ..)
            | Request::SetLen(path, _)
            | Request::MayWrite(path)
            | Request::InOverlay(path) => alloc::vec![path],
            Request::Rename(a, b) | Request::Same(a, b) | Request::Copy(a, b) => alloc::vec![a, b],
            Request::Guarded(_, request) => request.paths_mut(),
            Request::Installation | Request::Mounts(_) | Request::Background => Vec::new(),
        }
    }
}

/// Entries as kind ('d', 'f' or 'l'), size (8 bytes), name length (2) and name, one after the other.
pub fn encode_listing(entries: &[crate::fs::DirEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    for e in entries.iter().take(100_000) {
        out.push(match e.kind {
            crate::fs::Kind::Directory => b'd',
            crate::fs::Kind::Symlink(_) => b'l',
            crate::fs::Kind::File => b'f',
        });
        out.extend_from_slice(&e.size.to_le_bytes());
        let name = &e.name.as_bytes()[..e.name.len().min(255)];
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(name);
    }
    out
}

/// The refusal of a program that belongs to another system than the one it was started under.
pub const NOT_OF_SYSTEM: &str = "a Windows or DOS program, not one of this system";

/// The loaded data (empty after storing) or an error.
pub type Response = Result<Vec<u8>, &'static str>;
