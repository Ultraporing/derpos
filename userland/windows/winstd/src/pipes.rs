//! `hello-winstd pipes SELF`: named pipes (`\\.\pipe\name`) between threads and between processes. `SELF` is this
//! program's own file, started again as `child pipe NAME`. The output is the same on Windows and on DerpOS.

use crate::procs::{Handle, close, finish, wide};
use std::ffi::c_void;

unsafe extern "system" {
    fn CreateNamedPipeW(
        name: *const u16,
        open_mode: u32,
        pipe_mode: u32,
        instances: u32,
        out_size: u32,
        in_size: u32,
        timeout: u32,
        security: *const c_void,
    ) -> Handle;
    fn ConnectNamedPipe(pipe: Handle, overlapped: *const c_void) -> i32;
    fn DisconnectNamedPipe(pipe: Handle) -> i32;
    fn WaitNamedPipeW(name: *const u16, milliseconds: u32) -> i32;
    fn TransactNamedPipe(
        pipe: Handle,
        input: *const u8,
        input_size: u32,
        output: *mut u8,
        output_size: u32,
        read: *mut u32,
        overlapped: *const c_void,
    ) -> i32;
    fn SetNamedPipeHandleState(pipe: Handle, mode: *const u32, collect: *const u32, timeout: *const u32) -> i32;
    fn GetNamedPipeInfo(pipe: Handle, flags: *mut u32, out: *mut u32, input: *mut u32, instances: *mut u32) -> i32;
    fn PeekNamedPipe(
        pipe: Handle,
        buffer: *mut u8,
        size: u32,
        read: *mut u32,
        available: *mut u32,
        left: *mut u32,
    ) -> i32;
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *const c_void,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    fn ReadFile(file: Handle, buffer: *mut u8, size: u32, done: *mut u32, overlapped: *const c_void) -> i32;
    fn WriteFile(file: Handle, buffer: *const u8, size: u32, done: *mut u32, overlapped: *const c_void) -> i32;
    fn GetLastError() -> u32;
}

const DUPLEX: u32 = 3;
const INBOUND: u32 = 1;
const FIRST_INSTANCE: u32 = 0x0008_0000;
const MESSAGE: u32 = 4 | 2; // message type and read mode
const BYTE: u32 = 0;
const READ_MESSAGE: u32 = 2;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;
const INVALID: Handle = -1;

fn name(short: &str) -> Vec<u16> {
    wide(&format!("\\\\.\\pipe\\{short}"))
}

fn error(ok: i32) -> u32 {
    if ok != 0 { 0 } else { unsafe { GetLastError() } }
}

fn server(short: &str, mode: u32, pipe_mode: u32, instances: u32) -> (Handle, u32) {
    let handle =
        unsafe { CreateNamedPipeW(name(short).as_ptr(), mode, pipe_mode, instances, 4096, 4096, 0, std::ptr::null()) };
    (handle, if handle == INVALID { unsafe { GetLastError() } } else { 0 })
}

fn client(short: &str, access: u32) -> (Handle, u32) {
    let handle = unsafe { CreateFileW(name(short).as_ptr(), access, 0, std::ptr::null(), OPEN_EXISTING, 0, 0) };
    (handle, if handle == INVALID { unsafe { GetLastError() } } else { 0 })
}

fn connect(pipe: Handle) -> (i32, u32) {
    let ok = unsafe { ConnectNamedPipe(pipe, std::ptr::null()) };
    (ok, error(ok))
}

fn put(pipe: Handle, data: &str) -> (i32, u32, u32) {
    let mut done = 0;
    let ok = unsafe { WriteFile(pipe, data.as_ptr(), data.len() as u32, &mut done, std::ptr::null()) };
    (ok, done, error(ok))
}

/// A read of at most `size` bytes: the answer, the text, the error.
fn get(pipe: Handle, size: usize) -> (i32, String, u32) {
    let mut buffer = vec![0u8; size];
    let mut done = 0;
    let ok = unsafe { ReadFile(pipe, buffer.as_mut_ptr(), size as u32, &mut done, std::ptr::null()) };
    (ok, String::from_utf8_lossy(&buffer[..done as usize]).into_owned(), error(ok))
}

fn available(pipe: Handle) -> (i32, u32) {
    let mut count = 0;
    let ok =
        unsafe { PeekNamedPipe(pipe, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut count, std::ptr::null_mut()) };
    (ok, count)
}

fn set_read_mode(pipe: Handle, mode: u32) -> (i32, u32) {
    let ok = unsafe { SetNamedPipeHandleState(pipe, &mode, std::ptr::null(), std::ptr::null()) };
    (ok, error(ok))
}

fn info(pipe: Handle) -> (i32, u32, u32) {
    let (mut flags, mut out, mut input, mut instances) = (0, 0, 0, 0);
    let ok = unsafe { GetNamedPipeInfo(pipe, &mut flags, &mut out, &mut input, &mut instances) };
    (ok, flags, instances)
}

fn basics() {
    println!("missing client: {:?}", client("derp-none", GENERIC_READ | GENERIC_WRITE));
    println!("missing wait: {} {}", unsafe { WaitNamedPipeW(name("derp-none").as_ptr(), 10) }, unsafe {
        GetLastError()
    });
    let (empty, e) = server("", DUPLEX, BYTE, 1);
    println!("empty name: {} {e}", empty == INVALID);
    let (bad, e) = server("derp-a", 0, BYTE, 1);
    println!("no direction: {} {e}", bad == INVALID);
    let (bad, e) = server("derp-a", DUPLEX, READ_MESSAGE, 1);
    println!("read messages of a byte pipe: {} {e}", bad == INVALID);
    println!("bogus handle: {:?}", connect(0xDEAD0));
    let mut done = 0;
    let ok = unsafe { ReadFile(0xDEAD0, [0u8; 4].as_mut_ptr(), 4, &mut done, std::ptr::null()) };
    println!("read bogus: {ok} {}", error(ok));
}

/// One server and one client, one after the other, and what a client that comes first, goes or comes late sees.
fn bytes() {
    let (s, e) = server("derp-byte", DUPLEX, BYTE, 1);
    println!("server: {} {e}", s != INVALID);
    println!("same name again: {:?}", server("derp-byte", DUPLEX, BYTE, 1));
    println!("first instance of a name that exists: {:?}", server("derp-byte", DUPLEX | FIRST_INSTANCE, BYTE, 1).1);
    println!("listening: read {:?}, write {:?}", get(s, 10), put(s, "x"));
    println!("info server: {:?}", info(s));
    let (c, e) = client("derp-byte", GENERIC_READ | GENERIC_WRITE);
    println!("client: {} {e}", c != INVALID);
    println!("info client: {:?}", &info(c).0);
    println!("second client: {:?}", client("derp-byte", GENERIC_READ | GENERIC_WRITE));
    println!("connect after the client: {:?}", connect(s));
    println!("write: {:?}", put(c, "hello"));
    println!("write: {:?}", put(c, " pipe"));
    println!("available: {:?}", available(s));
    println!("read 4: {:?}", get(s, 4));
    println!("read 100: {:?}", get(s, 100));
    println!("reply: {:?}", put(s, "pong"));
    println!("client reads: {:?}", get(c, 100));
    close(c);
    println!("after the client left: read {:?}, write {:?}, connect {:?}", get(s, 10), put(s, "x"), connect(s));
    println!("disconnect: {}", unsafe { DisconnectNamedPipe(s) });
    println!("disconnected: read {:?}, write {:?}", get(s, 10), put(s, "x"));
    // a client can come once the server listens again
    let listening = std::thread::spawn(move || {
        let connected = connect(s);
        (connected.0, get(s, 100))
    });
    println!("wait: {}", unsafe { WaitNamedPipeW(name("derp-byte").as_ptr(), 5000) });
    let (c2, e) = client("derp-byte", GENERIC_READ | GENERIC_WRITE);
    println!("next client: {} {e}", c2 != INVALID);
    println!("write: {:?}", put(c2, "again"));
    println!("server: {:?}", listening.join().unwrap_or_default());
    println!("client disconnects: {:?}", (unsafe { DisconnectNamedPipe(c2) }, unsafe { GetLastError() }));
    println!("client connects: {:?}", connect(c2));
    close(s);
    println!("after the server left: read {:?}, write {:?}", get(c2, 10), put(c2, "x"));
    close(c2);
    println!("name is gone: {:?}", client("derp-byte", GENERIC_READ).1);
}

/// Instances of one name: a limit, and a client that is busy.
fn instances() {
    let all: Vec<(Handle, u32)> = (0..3).map(|_| server("derp-many", DUPLEX, BYTE, 3)).collect();
    println!("three instances: {:?}", all.iter().map(|s| s.1).collect::<Vec<_>>());
    println!("a fourth: {:?}", server("derp-many", DUPLEX, BYTE, 3).1);
    println!("another limit: {:?}", server("derp-many", DUPLEX, BYTE, 2).1);
    println!("another type: {:?}", server("derp-many", DUPLEX, MESSAGE, 3).1);
    let clients: Vec<(Handle, u32)> = (0..4).map(|_| client("derp-many", GENERIC_READ | GENERIC_WRITE)).collect();
    println!("four clients: {:?}", clients.iter().map(|c| c.1).collect::<Vec<_>>());
    println!("wait with none free: {} {}", unsafe { WaitNamedPipeW(name("derp-many").as_ptr(), 30) }, unsafe {
        GetLastError()
    });
    close(all[1].0);
    println!("wait of a closed instance: {}", unsafe { WaitNamedPipeW(name("derp-many").as_ptr(), 30) });
    for (handle, _) in all.iter().chain(&clients) {
        close(*handle);
    }
}

/// An inbound server: clients may only write.
fn directions() {
    let (s, _) = server("derp-in", INBOUND, BYTE, 1);
    println!("reading client: {:?}", client("derp-in", GENERIC_READ));
    let (c, e) = client("derp-in", GENERIC_WRITE);
    println!("writing client: {} {e}", c != INVALID);
    println!("write: {:?}", put(c, "one way"));
    println!("client reads: {:?}", get(c, 10));
    println!("server writes: {:?}", put(s, "x"));
    println!("server reads: {:?}", get(s, 100));
    close(c);
    close(s);
}

/// Messages keep their boundaries; a read that is too small gets ERROR_MORE_DATA.
fn messages() {
    let (s, _) = server("derp-msg", DUPLEX, MESSAGE, 1);
    let (c, _) = client("derp-msg", GENERIC_READ | GENERIC_WRITE);
    println!("info: {:?} {:?}", info(s), info(c).1);
    println!("client read mode: {:?}", set_read_mode(c, READ_MESSAGE));
    println!("write: {:?}", put(c, "hello"));
    println!("write: {:?}", put(c, "world!!"));
    println!("write nothing: {:?}", put(c, ""));
    println!("small read: {:?}", get(s, 4));
    println!("rest: {:?}", get(s, 16));
    println!("next message: {:?}", get(s, 16));
    println!("reply: {:?}", put(s, "two"));
    println!("reply: {:?}", put(s, "messages"));
    println!("client: {:?} {:?}", get(c, 100), get(c, 100));
    close(c);
    close(s);
}

fn threads() {
    let (s, _) = server("derp-thread", DUPLEX, MESSAGE, 1);
    let serving = std::thread::spawn(move || {
        let first = connect(s);
        let connected = first.0 == 1 || first.1 == 535;
        let request = get(s, 100);
        let reply = put(s, "answer to the request");
        let end = get(s, 100);
        close(s);
        format!("server: {connected:?} {request:?} {reply:?} {end:?}")
    });
    println!("wait: {}", unsafe { WaitNamedPipeW(name("derp-thread").as_ptr(), 5000) });
    let (c, e) = client("derp-thread", GENERIC_READ | GENERIC_WRITE);
    println!("client: {} {e}", c != INVALID);
    println!("transact on a byte read mode: {}", {
        let mut n = 0;
        let mut out = [0u8; 8];
        let ok = unsafe { TransactNamedPipe(c, b"x".as_ptr(), 1, out.as_mut_ptr(), 8, &mut n, std::ptr::null()) };
        (ok, error(ok)).0
    });
    set_read_mode(c, READ_MESSAGE);
    let mut reply = [0u8; 100];
    let mut n = 0;
    let ok =
        unsafe { TransactNamedPipe(c, b"the request".as_ptr(), 11, reply.as_mut_ptr(), 100, &mut n, std::ptr::null()) };
    println!("transact: {ok} {} {:?}", error(ok), String::from_utf8_lossy(&reply[..n as usize]));
    close(c);
    println!("{}", serving.join().unwrap_or_default());
}

fn others(program: &str) {
    let (s, _) = server("derp-child", DUPLEX, BYTE, 1);
    match crate::procenv::launch(program, "pipe derp-child", 0, None, None) {
        Ok(child) => {
            let connected = connect(s);
            println!("connect: {}", connected.0 == 1 || connected.1 == 535);
            println!("read: {:?}", get(s, 100));
            println!("reply: {:?}", put(s, "ack"));
            println!("end: {:?}", get(s, 100));
            finish("child", child);
        }
        Err(e) => println!("start failed: {e}"),
    }
    close(s);
}

pub fn run(program: &str) {
    basics();
    bytes();
    instances();
    directions();
    messages();
    threads();
    others(program);
    println!("pipes: done");
}

/// The other side: a client in another process. It says how it went with its exit code (the parent prints it).
pub fn child(arguments: &[String]) {
    let short = arguments.first().map(String::as_str).unwrap_or("");
    let wait = unsafe { WaitNamedPipeW(name(short).as_ptr(), 5000) };
    let (c, e) = client(short, GENERIC_READ | GENERIC_WRITE);
    let wrote = put(c, "from the child");
    let read = get(c, 100);
    close(c);
    let good = wait != 0 && e == 0 && wrote == (1, 14, 0) && read == (1, "ack".into(), 0);
    std::process::exit(if good { 0 } else { 9 });
}
