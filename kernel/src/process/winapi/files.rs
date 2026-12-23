//! Files, handles and directories.

use super::*;
use crate::process::named;

impl Process {
    /// Creates a handle for a Windows `CreateFile`.
    fn create_file(&mut self, path: String, access: u64, disposition: u32) -> u64 {
        // FILE_APPEND_DATA without the right to write anywhere: writes go to the end
        let append = access & 0x4000_0006 == 0x4;
        let write = access & 0x4000_0000 != 0 || append;
        let read = access & 0x8000_0000 != 0 || !write;
        let mut flags = match (read, write) {
            (_, false) => 0,
            (false, true) => 1,
            (true, true) => 2,
        };
        flags |= match disposition {
            1 => 0x40 | 0x80,
            2 => 0x40 | 0x200,
            4 => 0x40,
            5 => 0x200,
            _ => 0,
        };
        if append {
            flags |= 0x400;
        }
        let path = self.user_path(&path, true);
        let new = disposition == 4 && self.lookup(&path).is_err();
        let result = self.open_named(path, flags);
        // a file that was created or emptied is so on the volume at once, as other calls expect
        if result >= 0
            && write
            && (matches!(disposition, 1 | 2 | 5) || new)
            && let Err(error) = self.flush(result as u64)
        {
            if let Some(file) = self.file(result as u64) {
                file.writing = false; // nothing is stored at close
            }
            self.close(result as u64);
            self.set_error(error);
            return INVALID_HANDLE as u64;
        }
        if result < 0 {
            self.set_error(if result == ENOENT {
                2
            } else if result == EEXIST {
                80
            } else {
                fileops::windows_error(result)
            });
            INVALID_HANDLE as u64
        } else {
            result as u64 + HANDLE_BASE
        }
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let fd = |handle: u64| handle.wrapping_sub(HANDLE_BASE);
    let ok = |condition: bool, p: &mut Process| {
        p.set_error(if condition { 0 } else { 5 });
        Done::Return(condition as u64)
    };
    let none = Done::Return(0);
    match name {
        // GetStdHandle: -10 input, -11 output, -12 error
        "GetStdHandle" => Done::Return(match a[0] as u32 {
            0xFFFF_FFF6 => HANDLE_BASE,
            0xFFFF_FFF5 => HANDLE_BASE + 1,
            0xFFFF_FFF4 => HANDLE_BASE + 2,
            _ => INVALID_HANDLE as u64,
        }),
        // WriteFile and WriteConsoleA(handle, buffer, count, &written, reserved)
        "WriteFile" | "WriteConsoleA" => {
            let ov = if name == "WriteFile" { p.stack_argument(rsp, 0) } else { 0 };
            if p.wants_overlapped(a[0], ov) {
                return p.overlapped_io(true, [a[0], a[1], a[2], a[3], ov, 0]);
            }
            let n = p.write(fd(a[0]), a[1], a[2] & 0xFFFF_FFFF);
            if n >= 0 {
                p.store_dword(a[3], n as u32);
            }
            // a full pipe that never waits: nothing went in, and that is no error
            if n == EAGAIN && p.never_waits(a[0]) {
                p.store_dword(a[3], 0);
                return Done::Return(1);
            }
            if n == EPIPE && p.pipe_failed(a[0], 232) {
                p.store_dword(a[3], 0);
                return none;
            }
            if n == EBADF && p.descriptor_of(a[0]).is_none() {
                return p.no_such_handle();
            }
            ok(n >= 0, p)
        }
        // WriteConsoleW(handle, UTF-16 buffer, units, &written, reserved): converted to UTF-8 in heap memory
        "WriteConsoleW" => {
            let units = (a[2] & 0xFFFF_FFFF).min(1 << 16);
            if !p.accessible(a[1], units * 2, false) {
                return ok(false, p);
            }
            let text =
                String::from_utf16_lossy(unsafe { core::slice::from_raw_parts(a[1] as *const u16, units as usize) });
            let bytes = text.into_bytes();
            let buffer = p.heap_alloc(bytes.len() as u64);
            if buffer == 0 || p.copy_out(buffer, &bytes).is_err() {
                return ok(false, p);
            }
            let written = p.write(fd(a[0]), buffer, bytes.len() as u64);
            if written >= 0 {
                p.store_dword(a[3], units as u32);
            }
            ok(written >= 0, p)
        }
        // SetConsoleMode(handle, mode): only the input handle has modes (see Process::set_console_mode)
        "SetConsoleMode" => {
            if fd(a[0]) == 0 {
                p.set_console_mode(a[1] as u32);
            }
            ok(fd(a[0]) <= 2, p)
        }
        // SetConsoleCtrlHandler(handler, add): NULL with TRUE makes the program ignore Ctrl+C. A handler
        // function is accepted but not called: Ctrl+C ends the program (exit code 130).
        "SetConsoleCtrlHandler" => {
            if a[0] == 0 {
                p.ignore_interrupt(a[1] & 0xFFFF_FFFF != 0);
            }
            Done::Return(1)
        }
        "ReadFile" => {
            let ov = p.stack_argument(rsp, 0);
            if p.wants_overlapped(a[0], ov) {
                return p.overlapped_io(false, [a[0], a[1], a[2], a[3], ov, 0]);
            }
            p.winx.more_data = false;
            // an empty pipe that never waits says so, even to a read of nothing
            let empty = p.has_nothing_yet(a[0]);
            let n = if empty { EAGAIN } else { p.read(fd(a[0]), a[1], a[2] & 0xFFFF_FFFF) };
            if n == EAGAIN && p.pipe_failed(a[0], 232) {
                p.store_dword(a[3], 0);
                return none;
            }
            if n >= 0 {
                p.store_dword(a[3], n as u32);
            }
            // a message of a pipe that did not fit
            if n >= 0 && core::mem::take(&mut p.winx.more_data) {
                p.set_error(234);
                return none;
            }
            // the end of a pipe is an error on Windows, not a read of nothing
            if n == 0 && a[2] & 0xFFFF_FFFF != 0 && p.pipe_failed(a[0], 109) {
                return none;
            }
            if n == EBADF && p.descriptor_of(a[0]).is_none() {
                return p.no_such_handle();
            }
            ok(n >= 0, p)
        }
        // NtWriteFile and NtReadFile(handle, event, apc, context, &status block, buffer, length, &offset, key)
        "NtWriteFile" | "NtReadFile" => {
            let (block, buffer, length, offset) = (
                p.stack_argument(rsp, 0),
                p.stack_argument(rsp, 1),
                p.stack_argument(rsp, 2) & 0xFFFF_FFFF,
                p.stack_argument(rsp, 3),
            );
            let handle = fd(a[0]);
            let restore = p.file(handle).map(|f| f.at());
            if offset != 0 && p.accessible(offset, 8, false) {
                let at = unsafe { (offset as *const i64).read_unaligned() };
                if at >= 0 {
                    if let Some(f) = p.file(handle) {
                        f.set_at(at as usize);
                    }
                }
            }
            let n =
                if name == "NtWriteFile" { p.write(handle, buffer, length) } else { p.read(handle, buffer, length) };
            if offset != 0 {
                if let (Some(at), Some(f)) = (restore, p.file(handle)) {
                    f.set_at(at);
                }
            }
            let status: u64 = if n == EAGAIN && p.never_waits(a[0]) {
                if name == "NtReadFile" { ioops::PIPE_EMPTY as u64 } else { 0 }
            } else if n < 0 {
                0xC000_0001
            } else if n == 0 && name == "NtReadFile" && length > 0 {
                0xC000_0011
            } else {
                0
            };
            p.store_qword(block, status);
            p.store_qword(block.wrapping_add(8), if n > 0 { n as u64 } else { 0 });
            Done::Return(status)
        }
        // CreateFileA/W(name, access, share, security, disposition, flags, template)
        "CreateFileA" | "CreateFileW" => {
            let disposition = p.stack_argument(rsp, 0) as u32;
            let path = if name == "CreateFileA" { p.path(a[0]) } else { p.wide(a[0], 1024) };
            let Some(path) = path else {
                p.set_error(87);
                return Done::Return(INVALID_HANDLE as u64);
            };
            let overlapped = p.stack_argument(rsp, 1) & FLAG_OVERLAPPED != 0;
            if path.eq_ignore_ascii_case("NUL") || path.eq_ignore_ascii_case(NUL_PATH) {
                let inherit = p.asks_inherit(a[3]);
                return Done::Return(p.open_nul(inherit));
            }
            if path.get(..named::PREFIX.len()).is_some_and(|head| head.eq_ignore_ascii_case(named::PREFIX)) {
                let inherit = p.asks_inherit(a[3]);
                return Done::Return(p.open_pipe_client(&path, a[1], (inherit, overlapped)));
            }
            let handle = p.create_file(path, a[1], disposition);
            if handle != INVALID_HANDLE as u64 {
                p.set_overlapped(handle - HANDLE_BASE, overlapped);
                if p.asks_inherit(a[3]) {
                    p.set_inherit(handle - HANDLE_BASE, true);
                }
            }
            Done::Return(handle)
        }
        "CloseHandle" if a[0] >= BASE => {
            p.close_object(a[0]);
            Done::Return(1)
        }
        "CloseHandle" => {
            p.overlapped_closed(fd(a[0]));
            let result = p.close(fd(a[0]));
            ok(result >= 0, p)
        }
        // SetFilePointer(handle, low, &high, from): from the start, the current place or the end
        "SetFilePointer" => {
            let high = if a[2] != 0 { p.peek32(a[2]) as i64 } else { (a[1] as i32 >> 31) as i64 };
            let offset = high << 32 | (a[1] & 0xFFFF_FFFF) as i64;
            let place = p.file(fd(a[0])).filter(|f| !f.dir && f.pipe.is_none()).and_then(|f| {
                let base = match a[3] as u32 {
                    0 => 0,
                    1 => f.at() as i64,
                    2 => f.len() as i64,
                    _ => return None,
                };
                let at = base.checked_add(offset).filter(|&at| (0..=u32::MAX as i64).contains(&at))?;
                f.set_at(at as usize);
                Some(at as u64)
            });
            if let (Some(at), true) = (place, a[2] != 0) {
                p.store_dword(a[2], (at >> 32) as u32);
            }
            Done::Return(place.map_or(0xFFFF_FFFF, |at| at & 0xFFFF_FFFF))
        }
        // GetFileSize(handle, &high)
        "GetFileSize" => {
            let size = p.file(fd(a[0])).filter(|f| !f.dir && f.pipe.is_none()).map(|f| f.len());
            match size {
                Some(size) => {
                    p.store_dword(a[1], (size >> 32) as u32);
                    Done::Return(size & 0xFFFF_FFFF)
                }
                None => Done::Return(0xFFFF_FFFF),
            }
        }
        // GetFileInformationByHandle(handle, &info): a BY_HANDLE_FILE_INFORMATION of 52 bytes
        "GetFileInformationByHandle" => {
            let Some((dir, size)) = p.file(fd(a[0])).filter(|f| f.pipe.is_none()).map(|f| (f.dir, f.len())) else {
                return ok(false, p);
            };
            if !p.accessible(a[1], 52, true) {
                return ok(false, p);
            }
            let mut info = [0u8; 52];
            info[0..4].copy_from_slice(&(if dir { 0x10u32 } else { 0x20 }).to_le_bytes());
            info[32..36].copy_from_slice(&((size >> 32) as u32).to_le_bytes());
            info[36..40].copy_from_slice(&(size as u32).to_le_bytes());
            info[40..44].copy_from_slice(&1u32.to_le_bytes());
            unsafe { core::ptr::copy_nonoverlapping(info.as_ptr(), a[1] as *mut u8, 52) }
            ok(true, p)
        }
        // GetFileInformationByHandleEx(handle, class, buffer, size): basic (0), standard (1), attribute tag (9)
        "GetFileInformationByHandleEx" => {
            let Some((dir, size)) = p.file(fd(a[0])).filter(|f| f.pipe.is_none()).map(|f| (f.dir, f.len())) else {
                return ok(false, p);
            };
            let attributes: u32 = if dir { 0x10 } else { 0x20 };
            let mut out = [0u8; 40];
            let length = match a[1] {
                0 => {
                    out[32..36].copy_from_slice(&attributes.to_le_bytes());
                    40
                }
                1 => {
                    out[0..8].copy_from_slice(&size.to_le_bytes());
                    out[8..16].copy_from_slice(&size.to_le_bytes());
                    out[16..20].copy_from_slice(&1u32.to_le_bytes());
                    out[21] = dir as u8;
                    24
                }
                9 => {
                    out[0..4].copy_from_slice(&attributes.to_le_bytes());
                    8
                }
                _ => {
                    p.set_error(87);
                    return Done::Return(0);
                }
            };
            if a[3] < length as u64 || !p.accessible(a[2], length as u64, true) {
                p.set_error(24);
                return Done::Return(0);
            }
            unsafe { core::ptr::copy_nonoverlapping(out.as_ptr(), a[2] as *mut u8, length) }
            ok(true, p)
        }
        "GetCurrentDirectoryW" => {
            let folder = p.current_folder();
            Done::Return(p.put_wide(a[1], a[0], &folder))
        }
        "GetCurrentDirectoryA" => {
            let mut folder = p.current_folder().into_bytes();
            let needed = folder.len() as u64 + 1;
            folder.push(0);
            if a[0] >= needed && p.accessible(a[1], needed, true) {
                unsafe { core::ptr::copy_nonoverlapping(folder.as_ptr(), a[1] as *mut u8, needed as usize) }
                Done::Return(needed - 1)
            } else {
                Done::Return(needed)
            }
        }
        // GetFullPathNameW(name, size, buffer, &file part): the name from the current folder
        "GetFullPathNameW" => {
            let Some(name) = p.wide(a[0], 32768).filter(|n| !n.is_empty()) else { return none };
            let (path, file) = p.full_path(&name);
            let n = p.put_wide(a[2], a[1], &path);
            if n < a[1] {
                let part = file.map_or(0, |i| a[2] + path[..i].encode_utf16().count() as u64 * 2);
                p.store_qword(a[3], part);
            }
            Done::Return(n)
        }
        "GetFullPathNameA" => {
            let Some(name) = p.path(a[0]).filter(|n| !n.is_empty()) else { return none };
            let (path, file) = p.full_path(&name);
            let needed = path.len() as u64 + 1;
            if a[1] < needed || !p.accessible(a[2], needed, true) {
                return Done::Return(needed);
            }
            let mut bytes = path.clone().into_bytes();
            bytes.push(0);
            unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), a[2] as *mut u8, bytes.len()) }
            p.store_qword(a[3], file.map_or(0, |i| a[2] + i as u64));
            Done::Return(needed - 1)
        }
        _ => Done::Next,
    }
}
