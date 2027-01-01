//! Anonymous pipes, what a handle is, and which handles a child process gets.

use super::*;
use core::sync::atomic::Ordering;

const BROKEN_PIPE: u32 = 109;

impl Process {
    /// Was the program started without this standard handle?
    pub(in crate::process) fn no_standard(&self, descriptor: u64) -> bool {
        let slot = self.stdio.get(descriptor as usize).and_then(Option::as_ref);
        slot.is_some_and(|f| f.path == NO_HANDLE_PATH)
    }

    /// The descriptor behind a file handle.
    pub(in crate::process) fn descriptor_of(&mut self, handle: u64) -> Option<u64> {
        let descriptor = handle.checked_sub(HANDLE_BASE).filter(|&d| d < crate::limits::open_files() as u64 + 3)?;
        (descriptor < 3 && !self.no_standard(descriptor) || self.file(descriptor).is_some()).then_some(descriptor)
    }

    /// Is the handle a socket of the network layer?
    pub(in crate::process) fn socket_handle(&mut self, handle: u64) -> bool {
        self.descriptor_of(handle).is_some_and(|d| self.is_inet_socket(d))
    }

    /// Whether a child gets the handle of `descriptor`; the console's three are always passed on.
    pub(in crate::process) fn set_inherit(&mut self, descriptor: u64, inherit: bool) {
        if let Some(slot) = descriptor.checked_sub(3).filter(|&s| s < 64) {
            self.winx.inherit = self.winx.inherit & !(1 << slot) | (inherit as u64) << slot;
        }
    }

    pub(super) fn inherits(&self, descriptor: u64) -> bool {
        descriptor.checked_sub(3).is_none_or(|slot| slot < 64 && self.winx.inherit >> slot & 1 != 0)
    }

    /// `bInheritHandle` of the SECURITY_ATTRIBUTES at `attributes`.
    pub(super) fn asks_inherit(&mut self, attributes: u64) -> bool {
        attributes != 0 && self.peek32(attributes.wrapping_add(16)) != 0
    }

    /// CreateFile of NUL: an empty file that takes writes and drops them.
    pub(super) fn open_nul(&mut self, inherit: bool) -> u64 {
        self.open_marker(NUL_PATH, inherit)
    }

    /// A file that is no file: the path says what it stands for (NUL, the pipe file system).
    pub(super) fn open_marker(&mut self, path: &str, inherit: bool) -> u64 {
        let used = self.files.iter().filter(|f| f.is_some()).count();
        if used + 1 > crate::limits::open_files() {
            self.set_error(4);
            return INVALID_HANDLE as u64;
        }
        let first = self.files.iter().position(Option::is_none).unwrap_or(self.files.len());
        let file = OpenFile {
            pipe: None,
            device: None,
            path: path.into(),
            data: Arc::default(),
            at: Arc::default(),
            writing: false,
            dir: false,
            ranged: None,
            special: None,
        };
        let descriptor = self.add_file(Some(file), first) as u64;
        self.set_inherit(descriptor, inherit);
        self.set_overlapped(descriptor, false);
        descriptor + HANDLE_BASE
    }

    fn pipe_end(&mut self, handle: u64) -> Option<PipeEnd> {
        let descriptor = self.descriptor_of(handle)?;
        self.file(descriptor).and_then(|f| f.pipe.clone())
    }

    /// The answer to a call with a handle that is none.
    pub(super) fn no_such_handle(&mut self) -> Done {
        self.set_error(6);
        Done::Return(0)
    }

    /// `GetFileType`: 1 a file on disk, 2 a character device (the console), 3 a pipe.
    pub(super) fn file_type(&mut self, handle: u64) -> u64 {
        if self.pipe_end(handle).is_some() {
            return 3;
        }
        match handle.checked_sub(HANDLE_BASE) {
            Some(d @ 0..3) if self.no_standard(d) => {
                self.set_error(6);
                0
            }
            Some(d @ 0..3) if self.stdio[d as usize].is_none() => 2,
            _ => 1,
        }
    }

    /// The error of a `ReadFile` that got nothing or a `WriteFile` that failed, if the handle is a pipe.
    pub(super) fn pipe_failed(&mut self, handle: u64, error: u32) -> bool {
        let Some(end) = self.pipe_end(handle) else { return false };
        // the server end of an instance without a client has its own errors
        self.set_error(end.instance.as_ref().and_then(|i| i.state_error()).unwrap_or(error));
        true
    }

    /// The two ends of a new anonymous pipe as handles, to read and to write.
    pub(in crate::process) fn pipe_handles(&mut self, inherit: bool) -> Option<[u64; 2]> {
        let Ok((r, w)) = self.new_pipe() else {
            self.set_error(4); // too many open files
            return None;
        };
        self.set_inherit(r, inherit);
        self.set_inherit(w, inherit);
        self.set_overlapped(r, false);
        self.set_overlapped(w, false);
        Some([r + HANDLE_BASE, w + HANDLE_BASE])
    }

    fn create_pipe(&mut self, read: u64, write: u64, attributes: u64) -> bool {
        // nothing is made for handles that would have nowhere to go
        if !self.accessible(read, 8, true) || !self.accessible(write, 8, true) {
            self.set_error(87);
            return false;
        }
        let inherit = self.asks_inherit(attributes);
        let Some([r, w]) = self.pipe_handles(inherit) else { return false };
        self.store_qword(read, r);
        self.store_qword(write, w);
        true
    }

    /// `PeekNamedPipe`: what can be read, without taking it or waiting for it.
    fn peek_pipe(&mut self, rsp: u64, [handle, buffer, size, read]: [u64; 4]) -> bool {
        let Some(end) = self.pipe_end(handle).filter(|e| !e.write) else {
            self.set_error(6);
            return false;
        };
        let (available_at, left_at) = (self.stack_argument(rsp, 0), self.stack_argument(rsp, 1));
        // the writers first, as when reading: bytes written before the last close still count
        let open = end.pipe.writers.load(Ordering::Acquire) != 0;
        let wanted = if buffer == 0 { 0 } else { (size & 0xFFFF_FFFF).min(PIPE_SIZE as u64) };
        let (available, data) = {
            let bytes = end.pipe.bytes.lock();
            (bytes.len(), bytes.iter().take(wanted as usize).copied().collect::<Vec<u8>>())
        };
        if available == 0 && !open {
            self.set_error(BROKEN_PIPE);
            return false;
        }
        if !data.is_empty() {
            if !self.accessible(buffer, data.len() as u64, true) {
                self.set_error(87);
                return false;
            }
            usercopy::write_slice(buffer, &data);
        }
        self.store_dword(read, data.len() as u32);
        self.store_dword(available_at, available as u32);
        self.store_dword(left_at, 0);
        true
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let boolean = |ok: bool| Done::Return(ok as u64);
    match name {
        // CreatePipe(&read, &write, attributes, size)
        "CreatePipe" => boolean(p.create_pipe(a[0], a[1], a[2])),
        // PeekNamedPipe(pipe, buffer, size, &read, &available, &left in this message)
        "PeekNamedPipe" => boolean(p.peek_pipe(rsp, a)),
        // SetHandleInformation(handle, mask, flags): only HANDLE_FLAG_INHERIT
        "SetHandleInformation" => {
            if let Some(descriptor) = p.descriptor_of(a[0]) {
                if a[1] & 1 != 0 {
                    p.set_inherit(descriptor, a[2] & 1 != 0);
                }
                boolean(true)
            } else {
                boolean(p.object_kind(a[0]).is_some())
            }
        }
        "GetHandleInformation" => {
            let flags = match p.descriptor_of(a[0]) {
                Some(descriptor) => p.inherits(descriptor) as u32,
                None if p.object_kind(a[0]).is_some() => 0,
                None => {
                    p.set_error(6);
                    return boolean(false);
                }
            };
            p.store_dword(a[1], flags);
            boolean(true)
        }
        _ => Done::Next,
    }
}
