//! `hello-winstd overlapped`: overlapped I/O on named pipes and files, and `capture SELF`: a child's output captured
//! with `std::process::Command` (std reads its two pipes overlapped). The output is the same on Windows and on DerpOS.

use crate::procs::{Handle, close, wide};
use std::ffi::c_void;

unsafe extern "system" {
    pub fn CreateNamedPipeW(
        name: *const u16,
        open_mode: u32,
        pipe_mode: u32,
        instances: u32,
        out_size: u32,
        in_size: u32,
        timeout: u32,
        security: *const c_void,
    ) -> Handle;
    pub fn ConnectNamedPipe(pipe: Handle, overlapped: *mut Ov) -> i32;
    pub fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *const c_void,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    pub fn ReadFile(file: Handle, buffer: *mut u8, size: u32, done: *mut u32, overlapped: *mut Ov) -> i32;
    pub fn WriteFile(file: Handle, buffer: *const u8, size: u32, done: *mut u32, overlapped: *mut Ov) -> i32;
    pub fn CreateEventW(security: *const c_void, manual: i32, set: i32, name: *const u16) -> Handle;
    pub fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    fn WaitForMultipleObjects(count: u32, handles: *const Handle, all: i32, milliseconds: u32) -> u32;
    fn GetOverlappedResult(file: Handle, overlapped: *mut Ov, done: *mut u32, wait: i32) -> i32;
    pub fn GetOverlappedResultEx(file: Handle, overlapped: *mut Ov, done: *mut u32, ms: u32, alertable: i32) -> i32;
    fn CancelIo(file: Handle) -> i32;
    pub fn CancelIoEx(file: Handle, overlapped: *mut Ov) -> i32;
    pub fn DeleteFileW(name: *const u16) -> i32;
    pub fn GetLastError() -> u32;
}

pub const DUPLEX: u32 = 3;
pub const OVERLAPPED: u32 = 0x4000_0000;
pub const GENERIC_READ: u32 = 0x8000_0000;
pub const GENERIC_WRITE: u32 = 0x4000_0000;
pub const OPEN_EXISTING: u32 = 3;
pub const CREATE_ALWAYS: u32 = 2;
pub const INVALID: Handle = -1;
const PENDING: usize = 0x103;

/// OVERLAPPED.
#[repr(C)]
pub struct Ov {
    pub internal: usize,
    pub internal_high: usize,
    pub offset: u32,
    pub offset_high: u32,
    pub event: Handle,
}

/// An OVERLAPPED with its own manual-reset event, where it stays.
pub fn overlapped(offset: u32) -> Box<Ov> {
    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    Box::new(Ov { internal: 0, internal_high: 0, offset, offset_high: 0, event })
}

pub fn last(ok: i32) -> u32 {
    if ok != 0 { 0 } else { unsafe { GetLastError() } }
}

/// The start of a read or write: "started" for done at once and for pending alike, else the error.
pub fn started(ok: i32) -> String {
    match (ok, unsafe { GetLastError() }) {
        (0, 997 | 38) | (1, _) => "started".into(), // Windows may fail a read at the end of a file at once or later
        (_, e) => format!("error {e}"),
    }
}

pub fn read_start(file: Handle, buffer: &mut [u8], ov: &mut Ov) -> i32 {
    unsafe { ReadFile(file, buffer.as_mut_ptr(), buffer.len() as u32, std::ptr::null_mut(), ov) }
}

pub fn write_start(file: Handle, data: &[u8], ov: &mut Ov) -> i32 {
    unsafe { WriteFile(file, data.as_ptr(), data.len() as u32, std::ptr::null_mut(), ov) }
}

/// What GetOverlappedResult says without waiting: (answer, bytes, error).
pub fn result(file: Handle, ov: &mut Ov, wait: bool) -> (i32, u32, u32) {
    let mut n = 0;
    let ok = unsafe { GetOverlappedResult(file, ov, &mut n, wait as i32) };
    (ok, n, last(ok))
}

pub fn completed(ov: &Ov) -> bool {
    // HasOverlappedIoCompleted
    unsafe { std::ptr::read_volatile(&ov.internal) != PENDING }
}

pub fn pipe_name(short: &str) -> Vec<u16> {
    wide(&format!("\\\\.\\pipe\\{short}"))
}

/// A server and a client, both for overlapped use; the client connects while the server's connect is pending.
pub fn pair(short: &str) -> (Handle, Handle) {
    let server = unsafe {
        CreateNamedPipeW(pipe_name(short).as_ptr(), DUPLEX | OVERLAPPED, 0, 1, 4096, 4096, 0, std::ptr::null())
    };
    let mut connect = overlapped(0);
    let ok = unsafe { ConnectNamedPipe(server, &mut *connect) };
    println!("connect: {} {}", ok, last(ok));
    println!("connect done early: {}", completed(&connect));
    let client = unsafe {
        CreateFileW(
            pipe_name(short).as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            OVERLAPPED,
            0,
        )
    };
    println!("client: {}", client != INVALID);
    println!("connect event: {}", unsafe { WaitForSingleObject(connect.event, 5000) });
    println!("connect result: {:?} done {}", result(server, &mut connect, false), completed(&connect));
    close(connect.event);
    (server, client)
}

fn reads() {
    let (server, client) = pair("derp-overlapped");
    let mut buffer = [0u8; 64];
    let mut ov = overlapped(0);
    println!("read: {}", started(read_start(server, &mut buffer, &mut ov)));
    println!("not yet: {} {:?}", completed(&ov), result(server, &mut ov, false));
    println!("event not set: {}", unsafe { WaitForSingleObject(ov.event, 20) });
    let mut wo = overlapped(0);
    println!("write: {}", started(write_start(client, b"hello", &mut wo)));
    println!("write result: {:?}", result(client, &mut wo, true));
    println!("event: {}", unsafe { WaitForSingleObject(ov.event, 5000) });
    let got = result(server, &mut ov, false);
    println!("read result: {:?} {:?} {}", got, String::from_utf8_lossy(&buffer[..got.1 as usize]), completed(&ov));

    // data there before the read
    println!("write: {}", started(write_start(client, b"early", &mut wo)));
    println!("write result: {:?}", result(client, &mut wo, true));
    let mut ov = overlapped(0);
    println!("read: {}", started(read_start(server, &mut buffer, &mut ov)));
    println!("event: {}", unsafe { WaitForSingleObject(ov.event, 5000) });
    let got = result(server, &mut ov, true);
    println!("read result: {:?} {:?}", got, String::from_utf8_lossy(&buffer[..got.1 as usize]));

    // cancelled
    let mut ov = overlapped(0);
    println!("read: {}", started(read_start(server, &mut buffer, &mut ov)));
    println!("cancel: {}", unsafe { CancelIoEx(server, &mut *ov) });
    println!("cancelled: {:?}", result(server, &mut ov, true));
    println!("cancel again: {} {}", unsafe { CancelIoEx(server, &mut *ov) }, unsafe { GetLastError() });
    let mut ov = overlapped(0);
    println!("read: {}", started(read_start(server, &mut buffer, &mut ov)));
    println!("cancel all: {}", unsafe { CancelIo(server) });
    println!("cancelled: {:?}", result(server, &mut ov, true));

    // a wait with a limit
    let mut ov = overlapped(0);
    println!("read: {}", started(read_start(server, &mut buffer, &mut ov)));
    let mut n = 0;
    let ok = unsafe { GetOverlappedResultEx(server, &mut *ov, &mut n, 30, 0) };
    println!("result with a limit: {ok} {}", last(ok));
    let ok = unsafe { GetOverlappedResultEx(server, &mut *ov, &mut n, 0, 0) };
    println!("result at once: {ok} {}", last(ok));

    // the other end goes while the read waits
    close(client);
    println!("event: {}", unsafe { WaitForSingleObject(ov.event, 5000) });
    println!("broken: {:?}", result(server, &mut ov, false));
    close(server);
    close(ov.event);
    close(wo.event);
}

/// Two pipes, two reads, one wait for either; another thread writes.
fn two_pipes() {
    let (s1, c1) = pair("derp-ov-one");
    let (s2, c2) = pair("derp-ov-two");
    let (mut b1, mut b2) = ([0u8; 16], [0u8; 16]);
    let (mut o1, mut o2) = (overlapped(0), overlapped(0));
    println!("reads: {} {}", started(read_start(s1, &mut b1, &mut o1)), started(read_start(s2, &mut b2, &mut o2)));
    let writer = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(60));
        let mut ov = overlapped(0);
        let _ = write_start(c2, b"second", &mut ov);
        let _ = result(c2, &mut ov, true);
        std::thread::sleep(std::time::Duration::from_millis(60));
        let _ = write_start(c1, b"first!", &mut ov);
        let _ = result(c1, &mut ov, true);
    });
    let events = [o1.event, o2.event];
    println!("first to finish: {}", unsafe { WaitForMultipleObjects(2, events.as_ptr(), 0, 5000) });
    let two = result(s2, &mut o2, true);
    println!("second pipe: {:?} {:?}", two, String::from_utf8_lossy(&b2[..two.1 as usize]));
    println!("all: {}", unsafe { WaitForMultipleObjects(2, events.as_ptr(), 1, 5000) });
    let one = result(s1, &mut o1, true);
    println!("first pipe: {:?} {:?}", one, String::from_utf8_lossy(&b1[..one.1 as usize]));
    let _ = writer.join();
    for h in [s1, c1, s2, c2, o1.event, o2.event] {
        close(h);
    }
}

/// A file opened for overlapped use: the offset is in the OVERLAPPED.
fn files() {
    let path = std::env::temp_dir().join("derp-overlapped.tmp");
    let name = wide(&path.to_string_lossy());
    let file = unsafe {
        CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), CREATE_ALWAYS, OVERLAPPED, 0)
    };
    println!("file: {}", file != INVALID);
    let mut ov = overlapped(0);
    println!("write: {}", started(write_start(file, b"0123456789", &mut ov)));
    println!("written: {:?}", result(file, &mut ov, true));
    let mut ov = overlapped(4);
    println!("write: {}", started(write_start(file, b"abc", &mut ov)));
    println!("written: {:?}", result(file, &mut ov, true));
    let mut buffer = [0u8; 16];
    let mut ov = overlapped(2);
    println!("read: {}", started(read_start(file, &mut buffer, &mut ov)));
    let got = result(file, &mut ov, true);
    println!("read: {:?} {:?}", got, String::from_utf8_lossy(&buffer[..got.1 as usize]));
    let mut ov = overlapped(10);
    println!("read at the end: {}", started(read_start(file, &mut buffer, &mut ov)));
    println!("read at the end: {:?}", result(file, &mut ov, true));
    close(file);
    unsafe { DeleteFileW(name.as_ptr()) };
}

pub fn run() {
    reads();
    two_pipes();
    files();
    println!("overlapped: done");
}

/// `capture SELF`: a child's two output streams and its exit code, read by `std::process::Command`.
pub fn capture(program: &str) {
    match std::process::Command::new(program).args(["capturechild"]).output() {
        Ok(out) => {
            println!("status: {:?}", out.status.code());
            println!("stdout: {:?}", String::from_utf8_lossy(&out.stdout));
            println!("stderr: {:?}", String::from_utf8_lossy(&out.stderr));
        }
        Err(e) => println!("capture failed: {e}"),
    }
    match std::process::Command::new(program).args(["capturechild", "big"]).output() {
        Ok(out) => println!("big: {:?} {} {}", out.status.code(), out.stdout.len(), out.stderr.len()),
        Err(e) => println!("capture failed: {e}"),
    }
    println!("capture: done");
}

pub fn capture_child(arguments: &[String]) {
    if arguments.first().is_some_and(|a| a == "big") {
        let line = "x".repeat(99);
        for _ in 0..2000 {
            println!("{line}");
        }
        for _ in 0..1000 {
            eprintln!("{line}");
        }
        std::process::exit(0);
    }
    println!("to stdout");
    eprintln!("to stderr");
    std::process::exit(3);
}
