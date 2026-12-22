//! Anonymous pipes the way Rust's standard library makes them: NtOpenFile on `\??\PIPE\`, NtCreateNamedPipeFile
//! without a name relative to that, and NtOpenFile of the other end relative to the first. The ends are the same as
//! those of named pipes (named.rs); only a handle reaches an anonymous one.

use super::*;
use crate::process::named::{self, INBOUND, OUTBOUND};

const SUCCESS: u32 = 0;
const INVALID_PARAMETER: u32 = 0xC000_000D;
const INVALID_HANDLE_STATUS: u32 = 0xC000_0008;
const NAME_NOT_FOUND: u32 = 0xC000_0034;
const NAME_INVALID: u32 = 0xC000_0033;
const ACCESS_DENIED: u32 = 0xC000_0022;
const NO_RESOURCES: u32 = 0xC000_009A;
const PIPE_BUSY: u32 = 0xC000_00AE;
const OBJ_INHERIT: u32 = 2;
const SYNCHRONOUS: u64 = 0x30; // FILE_SYNCHRONOUS_IO_ALERT and _NONALERT: without them the handle is overlapped
const MESSAGE_TYPE: u64 = 1;
const COMPLETE_OPERATION: u64 = 1; // calls never wait
const GENERIC_READ: u64 = 0x8000_0000;
const GENERIC_WRITE: u64 = 0x4000_0000;
const NAME_LIMIT: u64 = 1024;

/// OBJECT_ATTRIBUTES: the handle the name is relative to, the name, the attributes.
struct Object {
    root: u64,
    name: String,
    inherit: bool,
}

impl Process {
    fn object_attributes(&mut self, address: u64) -> Option<Object> {
        if !self.accessible(address, 48, false) {
            return None;
        }
        let (root, name_at, attributes) =
            (self.peek64(address + 8), self.peek64(address + 16), self.peek32(address + 24));
        let name = if name_at == 0 {
            String::new()
        } else {
            // a UNICODE_STRING: the length in bytes, the maximum, the pointer
            let (bytes, units_at) = (u64::from(self.peek32(name_at) & 0xFFFF), self.peek64(name_at + 8));
            if bytes > NAME_LIMIT || bytes % 2 != 0 || (bytes > 0 && !self.accessible(units_at, bytes, false)) {
                return None;
            }
            // SAFETY: just checked
            let units = unsafe { core::slice::from_raw_parts(units_at as *const u16, (bytes / 2) as usize) };
            String::from_utf16_lossy(units)
        };
        Some(Object { root, name, inherit: attributes & OBJ_INHERIT != 0 })
    }

    /// The end of a call: the handle and the IO_STATUS_BLOCK, and the status.
    fn nt_done(&mut self, handle_at: u64, block: u64, handle: Option<u64>, status: u32) -> Done {
        if let Some(handle) = handle.filter(|_| status == SUCCESS) {
            self.store_qword(handle_at, handle);
        }
        self.store_qword(block, status as u64);
        self.store_qword(block.wrapping_add(8), 0);
        Done::Return(status as u64)
    }

    fn is_pipe_system(&mut self, handle: u64) -> bool {
        self.descriptor_of(handle).and_then(|d| self.file(d)).is_some_and(|f| f.path == PIPE_SYSTEM_PATH)
    }

    /// NtOpenFile(&handle, access, attributes, &status block, share, options)
    fn nt_open_file(&mut self, rsp: u64, a: [u64; 4]) -> Done {
        let options = self.stack_argument(rsp, 1);
        let Some(object) = self.object_attributes(a[2]) else {
            return self.nt_done(a[0], a[3], None, INVALID_PARAMETER);
        };
        let (access, overlapped) = (a[1], options & SYNCHRONOUS == 0);
        let (mut handle, mut status) = (None, NAME_NOT_FOUND);
        let system = object.name.eq_ignore_ascii_case("\\??\\PIPE\\")
            || object.name.eq_ignore_ascii_case("\\Device\\NamedPipe\\");
        if object.root == 0 && system {
            let opened = self.open_marker(PIPE_SYSTEM_PATH, false);
            handle = Some(opened).filter(|&h| h != INVALID_HANDLE as u64);
            status = if handle.is_some() { SUCCESS } else { NO_RESOURCES };
        } else if object.root != 0 && object.name.is_empty() {
            // the other end of an anonymous pipe: through the handle of the first
            status = match self.server_of(object.root) {
                Err(_) => INVALID_HANDLE_STATUS,
                Ok(instance) if !instance.take() => PIPE_BUSY,
                Ok(instance) => {
                    let opened = self.join_instance(instance, access, (object.inherit, overlapped));
                    handle = Some(opened).filter(|&h| h != INVALID_HANDLE as u64);
                    if handle.is_some() {
                        SUCCESS
                    } else if self.last_error() == 5 {
                        ACCESS_DENIED
                    } else {
                        NO_RESOURCES
                    }
                }
            };
        }
        self.nt_done(a[0], a[3], handle, status)
    }

    /// NtCreateNamedPipeFile(&handle, access, attributes, &status block, share, disposition, options, type,
    /// read mode, completion mode, max instances, in quota, out quota, timeout): only anonymous pipes.
    fn nt_create_pipe(&mut self, rsp: u64, a: [u64; 4]) -> Done {
        let [options, kind, _mode, completion, max] = [2, 3, 4, 5, 6].map(|n| self.stack_argument(rsp, n));
        let Some(object) = self.object_attributes(a[2]) else {
            return self.nt_done(a[0], a[3], None, INVALID_PARAMETER);
        };
        let fail = |p: &mut Process, status| p.nt_done(a[0], a[3], None, status);
        if object.root == 0 || !self.is_pipe_system(object.root) {
            return fail(self, NAME_INVALID);
        }
        if !object.name.is_empty() {
            return fail(self, NAME_INVALID); // pipes with names are made with CreateNamedPipe
        }
        let access = (if a[1] & (GENERIC_READ | 1) != 0 { INBOUND } else { 0 })
            | (if a[1] & (GENERIC_WRITE | 2) != 0 { OUTBOUND } else { 0 });
        if access == 0 || max & 0xFFFF_FFFF > 1 && max & 0xFFFF_FFFF != 0xFFFF_FFFF {
            return fail(self, INVALID_PARAMETER);
        }
        let instance = named::Instance::anonymous(access, kind & 0xFFFF_FFFF == MESSAGE_TYPE);
        let end = instance.server_end();
        end.nonblock.store(completion & 0xFFFF_FFFF == COMPLETE_OPERATION, Ordering::Release);
        let handle = self.add_pipe_file(end, (object.inherit, options & SYNCHRONOUS == 0));
        match handle {
            Some(handle) => self.nt_done(a[0], a[3], Some(handle), SUCCESS),
            None => fail(self, NO_RESOURCES),
        }
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    match name {
        "NtOpenFile" => p.nt_open_file(rsp, a),
        "NtCreateNamedPipeFile" => p.nt_create_pipe(rsp, a),
        _ => Done::Next,
    }
}
