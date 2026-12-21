//! `hello-winstd handlelist SELF`: a child started with STARTUPINFOEX and a handle list inherits those handles and no
//! other. `SELF` is this program's own file, started again as `handlechild A B`; the exit code says what worked.

use crate::procs::{Handle, ProcessInfo, StartupInfo, close, wide};
use std::ffi::c_void;

#[repr(C)]
struct StartupInfoEx {
    base: StartupInfo,
    attributes: *mut c_void,
}

#[repr(C)]
struct Security {
    length: u32,
    descriptor: *const c_void,
    inherit: i32,
}

unsafe extern "system" {
    fn CreatePipe(read: *mut Handle, write: *mut Handle, security: *const Security, size: u32) -> i32;
    fn ReadFile(file: Handle, buffer: *mut u8, size: u32, done: *mut u32, overlapped: *const c_void) -> i32;
    fn WriteFile(file: Handle, buffer: *const u8, size: u32, done: *mut u32, overlapped: *const c_void) -> i32;
    fn InitializeProcThreadAttributeList(list: *mut c_void, count: u32, flags: u32, size: *mut usize) -> i32;
    fn UpdateProcThreadAttribute(
        list: *mut c_void,
        flags: u32,
        attribute: usize,
        value: *const c_void,
        size: usize,
        previous: *mut c_void,
        returned: *mut usize,
    ) -> i32;
    fn DeleteProcThreadAttributeList(list: *mut c_void);
    fn CreateProcessW(
        application: *const u16,
        command_line: *mut u16,
        process_security: *const Security,
        thread_security: *const Security,
        inherit: i32,
        flags: u32,
        environment: *const c_void,
        directory: *const u16,
        startup: *const StartupInfoEx,
        info: *mut ProcessInfo,
    ) -> i32;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    fn GetExitCodeProcess(process: Handle, code: *mut u32) -> i32;
    fn GetLastError() -> u32;
}

const HANDLE_LIST: usize = 0x2_0002;
const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x8_0000;

fn pipe() -> (Handle, Handle) {
    let security = Security { length: size_of::<Security>() as u32, descriptor: std::ptr::null(), inherit: 1 };
    let (mut r, mut w) = (0, 0);
    unsafe { CreatePipe(&mut r, &mut w, &security, 0) };
    (r, w)
}

fn try_write(handle: Handle) -> bool {
    let mut done = 0;
    unsafe { WriteFile(handle, b"x".as_ptr(), 1, &mut done, std::ptr::null()) != 0 && done == 1 }
}

/// Starts the child with the handle list; its exit code and what the parent can read afterwards.
fn start(program: &str, list: &[Handle], line_handles: [Handle; 2]) -> Option<u32> {
    let mut size = 0usize;
    let first = unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size) };
    println!("size needed: {first} {} {}", unsafe { GetLastError() }, size > 0);
    let mut memory = vec![0u64; size.div_ceil(8)];
    let attributes = memory.as_mut_ptr() as *mut c_void;
    if unsafe { InitializeProcThreadAttributeList(attributes, 1, 0, &mut size) } == 0 {
        return None;
    }
    let set = unsafe {
        UpdateProcThreadAttribute(
            attributes,
            0,
            HANDLE_LIST,
            list.as_ptr() as *const c_void,
            std::mem::size_of_val(list),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    println!("list set: {set}");
    let mut startup = StartupInfoEx { base: StartupInfo::new(), attributes };
    startup.base.cb = size_of::<StartupInfoEx>() as u32;
    let mut line = wide(&format!("\"{program}\" handlechild {} {}", line_handles[0], line_handles[1]));
    let mut info = ProcessInfo::default();
    let ok = unsafe {
        CreateProcessW(
            std::ptr::null(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT,
            std::ptr::null(),
            std::ptr::null(),
            &startup,
            &mut info,
        )
    };
    unsafe { DeleteProcThreadAttributeList(attributes) };
    if ok == 0 {
        println!("start failed: {}", unsafe { GetLastError() });
        return None;
    }
    unsafe { WaitForSingleObject(info.process, 20_000) };
    let mut code = 0;
    unsafe { GetExitCodeProcess(info.process, &mut code) };
    close(info.thread);
    close(info.process);
    Some(code)
}

fn arrived(read: Handle) -> bool {
    let mut byte = [0u8; 1];
    let mut done = 0;
    unsafe { ReadFile(read, byte.as_mut_ptr(), 1, &mut done, std::ptr::null()) != 0 && done == 1 }
}

pub fn run(program: &str) {
    let ((read_a, write_a), (read_b, write_b)) = (pipe(), pipe());
    // only A is on the list: the child may use A's write end and not B's
    let code = start(program, &[write_a], [write_a, write_b]);
    println!("child code: {code:?}");
    close(write_a);
    close(write_b);
    println!("A got a byte: {}", arrived(read_a));
    println!("B got a byte: {}", arrived(read_b));
    // a handle that is not inheritable cannot be listed
    let mut plain = 0;
    let mut other = 0;
    unsafe { CreatePipe(&mut plain, &mut other, std::ptr::null(), 0) };
    println!("not inheritable: {:?}", start(program, &[other], [other, other]));
    println!("handlelist: done");
}

pub fn child(arguments: &[String]) {
    let handle = |n: usize| arguments.get(n).and_then(|a| a.parse::<Handle>().ok()).unwrap_or(0);
    let (a, b) = (try_write(handle(0)), try_write(handle(1)));
    std::process::exit(a as i32 | (b as i32) << 1);
}
