//! Windows programs (PE32+ executables, x86-64) and a small part of the Win32 API.
//!
//! The loader maps the image, applies the base relocations and points every import at a
//! 16 byte stub in the program's window. A stub puts the function's number in `eax` and runs
//! `syscall`; `Process`'s system call entry sends such a process here instead of to the
//! Linux calls. Win32 functions are implemented on top of the Linux style file and memory
//! calls of `process.rs` (this is a child module of it). A function that is not implemented
//! ends the program with a message naming it when the program calls it.

use super::*;

/// Where the import stubs lie, from the program's image base.
pub(super) const STUBS: u64 = 0x900_0000;
const MAX_IMPORTS: usize = 256;
/// A handle is the file descriptor plus this, so that no handle is 0.
const HANDLE_BASE: u64 = 0x100;
const INVALID_HANDLE: i64 = -1;

const KNOWN: [&str; 24] = [
    "", "ExitProcess", "GetStdHandle", "WriteFile", "WriteConsoleA", "ReadFile", "CreateFileA", "CloseHandle",
    "GetFileSize", "GetCommandLineA", "GetLastError", "SetLastError", "VirtualAlloc", "VirtualFree",
    "GetProcessHeap", "HeapAlloc", "HeapFree", "GetModuleHandleA", "GetTickCount", "Sleep",
    "GetCurrentProcessId", "DeleteFileA", "CreateDirectoryA", "RemoveDirectoryA",
];
/// Numbers from here are imports that are not implemented; `Process::win_names` names them.
const UNKNOWN: u64 = 1000;

impl Process {
    /// Loads a PE32+ image; returns the entry point.
    pub(super) fn load_pe(&mut self, file: &[u8]) -> Result<u64, &'static str> {
        const BAD: &str = "damaged PE file";
        let bytes = |at: u64, n: u64| -> Result<&[u8], &'static str> {
            let end = at.checked_add(n).ok_or(BAD)?;
            file.get(usize::try_from(at).map_err(|_| BAD)?..usize::try_from(end).map_err(|_| BAD)?).ok_or(BAD)
        };
        let number = |at: u64, n: u64| -> Result<u64, &'static str> {
            Ok(bytes(at, n)?.iter().rev().fold(0, |value, &b| value << 8 | b as u64))
        };
        let pe = number(0x3C, 4)?;
        if bytes(pe, 4)? != b"PE\0\0" || number(pe + 4, 2)? != 0x8664 {
            return Err("not a 64-bit x86 Windows program");
        }
        let (sections, optional_size, optional) = (number(pe + 6, 2)?, number(pe + 20, 2)?, pe + 24);
        if number(optional, 2)? != 0x20B {
            return Err("not a PE32+ program");
        }
        let entry = number(optional + 16, 4)?;
        let image_base = number(optional + 24, 8)?;
        let (size, headers) = (number(optional + 56, 4)?, number(optional + 60, 4)?);
        let (imports, relocations, relocation_size) = (number(optional + 120, 4)?, number(optional + 152, 4)?, number(optional + 156, 4)?);
        if size == 0 || size > 1 << 26 || headers > size || entry >= size || sections > 96 {
            return Err(BAD);
        }
        let image = IMAGE;
        // the headers, then the sections
        self.copy_in(image, bytes(0, headers.min(file.len() as u64))?, false, false)?;
        for i in 0..sections {
            let s = optional + optional_size + i * 40;
            let (virtual_size, rva, raw_size, raw) = (number(s + 8, 4)?, number(s + 12, 4)?, number(s + 16, 4)?, number(s + 20, 4)?);
            let flags = number(s + 36, 4)?;
            let length = virtual_size.max(raw_size);
            if rva.checked_add(length).is_none_or(|e| e > size) {
                return Err(BAD);
            }
            let (write, execute) = (flags & 0x8000_0000 != 0, flags & 0x2000_0000 != 0);
            let mut page = (image + rva) & !(PAGE - 1);
            while page < image + rva + length {
                self.map(page, write, execute)?;
                page += PAGE;
            }
            if raw_size > 0 {
                self.copy_in(image + rva, bytes(raw, raw_size.min(virtual_size.max(1)))?, write, execute)?;
            }
        }
        // base relocations: the image does not lie where it was linked to
        let delta = image.wrapping_sub(image_base);
        let mut at = 0;
        while relocations != 0 && at + 8 <= relocation_size {
            let (page, block) = (self.read_dword(image + relocations + at)? as u64, self.read_dword(image + relocations + at + 4)? as u64);
            if block < 8 || at + block > relocation_size {
                return Err(BAD);
            }
            for j in 0..(block - 8) / 2 {
                let entry = self.read_word16(image + relocations + at + 8 + j * 2)?;
                match entry >> 12 {
                    0 => {}
                    10 => {
                        let target = image + page + (entry as u64 & 0xFFF);
                        let value = self.read_qword(target)?.wrapping_add(delta);
                        self.write_qword(target, value)?;
                    }
                    _ => return Err("unsupported relocation in the Windows program"),
                }
            }
            at += block;
        }
        // imports: every function gets a stub
        let mut slots = 0usize;
        let mut descriptor = imports;
        while imports != 0 {
            let (lookup, name, table) = (
                self.read_dword(image + descriptor)? as u64,
                self.read_dword(image + descriptor + 12)?,
                self.read_dword(image + descriptor + 16)? as u64,
            );
            if name == 0 && table == 0 {
                break;
            }
            let mut index = 0;
            loop {
                let thunk = if lookup != 0 { lookup } else { table };
                let value = self.read_qword(image + thunk + index * 8)?;
                if value == 0 {
                    break;
                }
                if slots >= MAX_IMPORTS {
                    return Err("too many imports");
                }
                let function = if value >> 63 != 0 {
                    alloc::format!("ordinal {}", value & 0xFFFF)
                } else {
                    let mut text = Vec::new();
                    for k in 0..256 {
                        match self.read_byte(image + (value & 0x7FFF_FFFF) + 2 + k)? {
                            0 => break,
                            b => text.push(b),
                        }
                    }
                    String::from_utf8_lossy(&text).into_owned()
                };
                let id = match KNOWN.iter().position(|k| *k == function && !k.is_empty()) {
                    Some(n) => n as u64,
                    None => {
                        self.win_names.push(function);
                        UNKNOWN + self.win_names.len() as u64 - 1
                    }
                };
                let stub = STUBS + slots as u64 * 16;
                // mov r10, rcx; mov eax, id; syscall; ret
                let mut code = [0xCC; 16];
                code[..3].copy_from_slice(&[0x49, 0x89, 0xCA]);
                code[3] = 0xB8;
                code[4..8].copy_from_slice(&(id as u32).to_le_bytes());
                code[8..11].copy_from_slice(&[0x0F, 0x05, 0xC3]);
                self.copy_in(image + stub, &code, false, true)?;
                self.write_qword(image + table + index * 8, image + stub)?;
                slots += 1;
                index += 1;
            }
            descriptor += 20;
        }
        self.windows = true;
        Ok(image.checked_add(entry).filter(|&e| e < MAPPINGS).ok_or(BAD)?)
    }

    fn read_byte(&mut self, address: u64) -> Result<u8, &'static str> {
        let physical = self.translate(address, false).ok_or("damaged PE file")?;
        Ok(unsafe { *(physical as *const u8) })
    }

    fn read_word16(&mut self, address: u64) -> Result<u16, &'static str> {
        Ok(self.read_byte(address)? as u16 | (self.read_byte(address + 1)? as u16) << 8)
    }

    fn read_dword(&mut self, address: u64) -> Result<u32, &'static str> {
        Ok(self.read_word16(address)? as u32 | (self.read_word16(address + 2)? as u32) << 16)
    }

    fn read_qword(&mut self, address: u64) -> Result<u64, &'static str> {
        Ok(self.read_dword(address)? as u64 | (self.read_dword(address + 4)? as u64) << 32)
    }

    fn write_qword(&mut self, address: u64, value: u64) -> Result<(), &'static str> {
        self.copy_in(address, &value.to_le_bytes(), true, false)
    }

    /// A Windows path as DerpOS knows it: slashes, no drive letter.
    fn windows_path(&mut self, address: u64) -> Option<String> {
        let path = self.path(address)?.replace('\\', "/");
        let path = path.strip_prefix("//?/").unwrap_or(&path);
        let path = if path.as_bytes().get(1) == Some(&b':') { &path[2..] } else { path };
        Some(String::from(path))
    }

    fn store_dword(&mut self, address: u64, value: u32) {
        if address != 0 && self.accessible(address, 4, true) {
            unsafe { (address as *mut u32).write_unaligned(value) }
        }
    }

    /// The fifth and later arguments lie on the stack, after the return address and the shadow space.
    fn stack_argument(&mut self, rsp: u64, n: u64) -> u64 {
        let at = rsp + 0x28 + n * 8;
        if self.accessible(at, 8, false) { unsafe { (at as *const u64).read_unaligned() } } else { 0 }
    }
}

enum Done {
    Return(u64),
    Exit(i32),
}

/// A system call of a Windows program: `rax` is the function, the arguments are in r10 (rcx), rdx, r8 and r9.
pub(super) fn dispatch(process: &mut Process, own: &Own, frame: &mut Frame) -> bool {
    let id = frame.saved[14];
    let args = [frame.saved[5], frame.saved[11], frame.saved[7], frame.saved[6]];
    cpu::sti();
    own.lock();
    let done = call(process, frame.rsp, id, args);
    match done {
        Done::Exit(code) => {
            process.thread_exit(true, code & 0xFF);
            own.unlock();
            cpu::cli();
            task::exit_user();
            true
        }
        Done::Return(value) => {
            own.unlock();
            cpu::cli();
            frame.saved[14] = value;
            killed_for(Some(process), frame)
        }
    }
}

fn call(p: &mut Process, rsp: u64, id: u64, a: [u64; 4]) -> Done {
    let fd = |handle: u64| handle.wrapping_sub(HANDLE_BASE);
    let ok = |condition: bool, p: &mut Process| {
        p.win_error = if condition { 0 } else { 5 };
        Done::Return(condition as u64)
    };
    match id {
        1 => Done::Exit(a[0] as i32),
        // GetStdHandle: -10 input, -11 output, -12 error
        2 => Done::Return(match a[0] as u32 {
            0xFFFF_FFF6 => HANDLE_BASE,
            0xFFFF_FFF5 => HANDLE_BASE + 1,
            0xFFFF_FFF4 => HANDLE_BASE + 2,
            _ => INVALID_HANDLE as u64,
        }),
        // WriteFile and WriteConsoleA(handle, buffer, count, &written, reserved)
        3 | 4 => {
            let n = p.write(fd(a[0]), a[1], a[2] & 0xFFFF_FFFF);
            if n >= 0 {
                p.store_dword(a[3], n as u32);
            }
            ok(n >= 0, p)
        }
        5 => {
            let n = p.read(fd(a[0]), a[1], a[2] & 0xFFFF_FFFF);
            if n >= 0 {
                p.store_dword(a[3], n as u32);
            }
            ok(n >= 0, p)
        }
        // CreateFileA(name, access, share, security, disposition, flags, template)
        6 => {
            let disposition = p.stack_argument(rsp, 0) as u32;
            let write = a[1] & 0x4000_0000 != 0;
            let read = a[1] & 0x8000_0000 != 0 || !write;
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
            let Some(path) = p.windows_path(a[0]) else {
                p.win_error = 87;
                return Done::Return(INVALID_HANDLE as u64);
            };
            let result = p.open_named(path, flags);
            if result < 0 {
                p.win_error = if result == ENOENT { 2 } else if result == EEXIST { 80 } else { 5 };
                Done::Return(INVALID_HANDLE as u64)
            } else {
                Done::Return(result as u64 + HANDLE_BASE)
            }
        }
        7 => {
            let result = p.close(fd(a[0]));
            ok(result >= 0, p)
        }
        // GetFileSize(handle, &high)
        8 => {
            let size = p.file(fd(a[0])).filter(|f| !f.dir && f.pipe.is_none()).map(|f| f.data.len() as u64);
            match size {
                Some(size) => {
                    p.store_dword(a[1], (size >> 32) as u32);
                    Done::Return(size & 0xFFFF_FFFF)
                }
                None => Done::Return(0xFFFF_FFFF),
            }
        }
        9 => Done::Return(p.cmdline),
        10 => Done::Return(p.win_error as u64),
        11 => {
            p.win_error = a[0] as u32;
            Done::Return(0)
        }
        // VirtualAlloc(address, size, type, protection)
        12 => {
            let protection = match a[3] as u32 & 0xFF {
                0x01 => 0,
                0x02 => 1,
                0x04 => 3,
                0x10 => 4,
                0x20 => 5,
                0x40 => 7,
                _ => 3,
            };
            let result = p.mmap(0, a[1], protection, 0x22, u64::MAX, 0);
            Done::Return(if result < 0 { 0 } else { result as u64 })
        }
        13 => Done::Return(1),
        14 => Done::Return(0x1000),
        // HeapAlloc(heap, flags, size): memory comes from fresh pages (and is zero)
        15 => {
            let result = p.mmap(0, a[2].max(1), 3, 0x22, u64::MAX, 0);
            Done::Return(if result < 0 { 0 } else { result as u64 })
        }
        16 => Done::Return(1),
        17 => Done::Return(IMAGE),
        18 => Done::Return(cpu::ticks() * 1000 / cpu::TIMER_HZ),
        19 => {
            let until = cpu::ticks() + (a[0] & 0xFFFF_FFFF).min(3_600_000) * cpu::TIMER_HZ / 1000;
            while cpu::ticks() < until && !p.interrupted() {
                task::sleep(1);
            }
            Done::Return(0)
        }
        20 => Done::Return(p.id as u64),
        21 | 23 => {
            let Some(path) = p.windows_path(a[0]) else { return Done::Return(0) };
            let result = match p.ask(Request::Remove(path)) {
                Ok(_) => 0,
                Err(e) => Process::errno(e),
            };
            ok(result == 0, p)
        }
        22 => {
            let Some(path) = p.windows_path(a[0]) else { return Done::Return(0) };
            let result = match p.ask(Request::Mkdir(path)) {
                Ok(_) => 0,
                Err(e) => Process::errno(e),
            };
            ok(result == 0, p)
        }
        n if n >= UNKNOWN => {
            let name = p.win_names.get((n - UNKNOWN) as usize).cloned().unwrap_or_default();
            console::print_for(p.output_terminal, &alloc::format!("\nthe Windows function {name} is not implemented\n"));
            Done::Exit(127)
        }
        _ => Done::Exit(127),
    }
}
