//! The functions of KERNEL32 the program uses, their structures, and text without a standard library.

use core::ffi::c_void;

/// Handles are as wide as a pointer.
pub type Handle = isize;

pub const NULL: *const c_void = core::ptr::null();
pub const INFINITE: u32 = u32::MAX;
pub const CREATE_SUSPENDED: u32 = 4;
pub const STD_INPUT: u32 = -10i32 as u32;
pub const STD_OUTPUT: u32 = -11i32 as u32;
pub const STD_ERROR: u32 = -12i32 as u32;
const USE_STD_HANDLES: u32 = 0x100;

#[repr(C)]
pub struct Security {
    length: u32,
    descriptor: *const c_void,
    inherit: i32,
}

impl Security {
    pub fn inherit() -> Security {
        Security { length: size_of::<Security>() as u32, descriptor: NULL, inherit: 1 }
    }
}

#[repr(C)]
pub struct StartupInfo {
    cb: u32,
    pointers: [usize; 3],
    numbers: [u32; 7],
    flags: u32,
    show: [u16; 2],
    reserved: usize,
    std: [Handle; 3],
}

impl StartupInfo {
    pub fn new(std: [Handle; 3]) -> StartupInfo {
        let flags = if std == [0; 3] { 0 } else { USE_STD_HANDLES };
        let cb = size_of::<StartupInfo>() as u32;
        StartupInfo { cb, pointers: [0; 3], numbers: [0; 7], flags, show: [0; 2], reserved: 0, std }
    }
}

/// PROCESS_INFORMATION
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Child {
    pub process: Handle,
    pub thread: Handle,
    pub pid: u32,
    tid: u32,
}

#[cfg_attr(target_arch = "x86", link(name = "kernel32", kind = "raw-dylib", import_name_type = "undecorated"))]
#[cfg_attr(not(target_arch = "x86"), link(name = "kernel32", kind = "raw-dylib"))]
unsafe extern "system" {
    pub fn CreateProcessA(
        application: *const c_void,
        line: *mut u8,
        process: *const c_void,
        thread: *const c_void,
        inherit: i32,
        flags: u32,
        environment: *const c_void,
        folder: *const c_void,
        startup: *mut StartupInfo,
        information: *mut Child,
    ) -> i32;
    pub fn CreateProcessW(
        application: *const c_void,
        line: *mut u16,
        process: *const c_void,
        thread: *const c_void,
        inherit: i32,
        flags: u32,
        environment: *const c_void,
        folder: *const c_void,
        startup: *mut StartupInfo,
        information: *mut Child,
    ) -> i32;
    pub fn OpenProcess(access: u32, inherit: i32, id: u32) -> Handle;
    pub fn GetCurrentProcess() -> Handle;
    pub fn DuplicateHandle(
        from: Handle,
        handle: Handle,
        to: Handle,
        new: *mut Handle,
        access: u32,
        inherit: i32,
        options: u32,
    ) -> i32;
    pub fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    pub fn GetExitCodeProcess(process: Handle, code: *mut u32) -> i32;
    pub fn TerminateProcess(process: Handle, code: u32) -> i32;
    pub fn ResumeThread(thread: Handle) -> u32;
    pub fn CreatePipe(read: *mut Handle, write: *mut Handle, security: *const Security, size: u32) -> i32;
    pub fn SetHandleInformation(handle: Handle, mask: u32, flags: u32) -> i32;
    pub fn CloseHandle(handle: Handle) -> i32;
    pub fn GetStdHandle(which: u32) -> Handle;
    pub fn CreateFileA(
        name: *const u8,
        access: u32,
        share: u32,
        security: *const Security,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    pub fn ReadFile(file: Handle, buffer: *mut u8, size: u32, done: *mut u32, overlapped: *const c_void) -> i32;
    fn WriteFile(file: Handle, buffer: *const u8, size: u32, done: *mut u32, overlapped: *const c_void) -> i32;
    fn GetCommandLineA() -> *const u8;
    pub fn GetLastError() -> u32;
    pub fn Sleep(milliseconds: u32);
    pub fn ExitProcess(code: u32) -> !;
}

pub fn write_to(handle: Handle, data: &[u8]) -> bool {
    let mut done = 0;
    unsafe { WriteFile(handle, data.as_ptr(), data.len() as u32, &mut done, NULL) != 0 }
}

/// A line on standard output.
pub fn say(line: &str) {
    let output = unsafe { GetStdHandle(STD_OUTPUT) };
    write_to(output, line.as_bytes());
    write_to(output, b"\n");
}

/// The word number `n` of the command line (none of them has spaces).
pub fn argument(n: usize) -> Option<&'static str> {
    // SAFETY: the command line ends with a NUL and stays for the whole run
    let line = unsafe {
        let start = GetCommandLineA();
        let mut length = 0;
        while *start.add(length) != 0 {
            length += 1;
        }
        core::str::from_utf8(core::slice::from_raw_parts(start, length)).unwrap_or("")
    };
    line.split(' ').filter(|w| !w.is_empty()).nth(n)
}

/// Text of a fixed size; what does not fit is left out.
pub struct Text {
    data: [u8; 256],
    length: usize,
}

impl Text {
    pub fn new() -> Text {
        Text { data: [0; 256], length: 0 }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.data[..self.length]).unwrap_or("?")
    }

    pub fn bytes(&mut self) -> *mut u8 {
        self.data.as_mut_ptr()
    }

    pub fn bytes_slice(&self) -> &[u8] {
        &self.data[..self.length]
    }

    pub fn add(&mut self, text: &str) -> &mut Text {
        for &byte in text.as_bytes() {
            if self.length < self.data.len() {
                self.data[self.length] = byte;
                self.length += 1;
            }
        }
        self
    }

    pub fn number(&mut self, mut value: u32) -> &mut Text {
        let mut digits = [0u8; 10];
        let mut first = digits.len();
        loop {
            first -= 1;
            digits[first] = b'0' + (value % 10) as u8;
            value /= 10;
            if value == 0 {
                break;
            }
        }
        self.add(core::str::from_utf8(&digits[first..]).unwrap_or("?"))
    }

    /// Everything that comes until the other end is closed.
    pub fn read_all(&mut self, handle: Handle) {
        while self.length < self.data.len() {
            let room = &mut self.data[self.length..];
            let mut done = 0;
            let ok = unsafe { ReadFile(handle, room.as_mut_ptr(), room.len() as u32, &mut done, NULL) };
            if ok == 0 || done == 0 {
                break;
            }
            self.length += done as usize;
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
