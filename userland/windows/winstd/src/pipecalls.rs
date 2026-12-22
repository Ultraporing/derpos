//! `hello-winstd pipecalls`: CallNamedPipe, TransactNamedPipe with an OVERLAPPED and pipes that never wait
//! (PIPE_NOWAIT). The output is the same on Windows and on DerpOS.

use crate::overlapped::*;
use crate::procs::{Handle, close};
use std::ffi::c_void;

unsafe extern "system" {
    fn CallNamedPipeW(
        name: *const u16,
        input: *const u8,
        input_size: u32,
        output: *mut u8,
        output_size: u32,
        read: *mut u32,
        timeout: u32,
    ) -> i32;
    fn CallNamedPipeA(
        name: *const u8,
        input: *const u8,
        input_size: u32,
        output: *mut u8,
        output_size: u32,
        read: *mut u32,
        timeout: u32,
    ) -> i32;
    fn TransactNamedPipe(
        pipe: Handle,
        input: *const u8,
        input_size: u32,
        output: *mut u8,
        output_size: u32,
        read: *mut u32,
        overlapped: *mut Ov,
    ) -> i32;
    fn SetNamedPipeHandleState(pipe: Handle, mode: *const u32, collect: *const c_void, timeout: *const c_void) -> i32;
    fn GetNamedPipeHandleStateW(
        pipe: Handle,
        state: *mut u32,
        instances: *mut u32,
        collect: *mut u32,
        timeout: *mut u32,
        user: *mut u16,
        user_size: u32,
    ) -> i32;
    fn DisconnectNamedPipe(pipe: Handle) -> i32;
}

const MESSAGE: u32 = 4 | 2;
const NOWAIT: u32 = 1;

fn server(short: &str, flags: u32, mode: u32) -> Handle {
    unsafe { CreateNamedPipeW(pipe_name(short).as_ptr(), DUPLEX | flags, mode, 1, 4096, 4096, 0, std::ptr::null()) }
}

fn client(short: &str, flags: u32) -> Handle {
    let access = GENERIC_READ | GENERIC_WRITE;
    unsafe { CreateFileW(pipe_name(short).as_ptr(), access, 0, std::ptr::null(), OPEN_EXISTING, flags, 0) }
}

fn put(pipe: Handle, data: &[u8]) -> (i32, u32, u32) {
    let mut done = 0;
    let ok = unsafe { WriteFile(pipe, data.as_ptr(), data.len() as u32, &mut done, std::ptr::null_mut()) };
    (ok, done, last(ok))
}

fn get(pipe: Handle, size: usize) -> (i32, String, u32) {
    let (mut buffer, mut done) = (vec![0u8; size], 0);
    let ok = unsafe { ReadFile(pipe, buffer.as_mut_ptr(), size as u32, &mut done, std::ptr::null_mut()) };
    (ok, String::from_utf8_lossy(&buffer[..done as usize]).into_owned(), last(ok))
}

fn connect(pipe: Handle) -> (i32, u32) {
    let ok = unsafe { ConnectNamedPipe(pipe, std::ptr::null_mut()) };
    (ok, last(ok))
}

fn set_mode(pipe: Handle, mode: u32) -> (i32, u32) {
    let ok = unsafe { SetNamedPipeHandleState(pipe, &mode, std::ptr::null(), std::ptr::null()) };
    (ok, last(ok))
}

fn state(pipe: Handle) -> (i32, u32, u32) {
    let (mut state, mut instances, none) = (0, 0, std::ptr::null_mut());
    let ok = unsafe { GetNamedPipeHandleStateW(pipe, &mut state, &mut instances, none, none, std::ptr::null_mut(), 0) };
    (ok, state, instances)
}

/// CallNamedPipe: the answer, the reply, the error.
fn call(short: &str, request: &str, room: usize, timeout: u32) -> (i32, String, u32) {
    let (mut buffer, mut done) = (vec![0u8; room], 0);
    let (name, out) = (pipe_name(short), buffer.as_mut_ptr());
    let ok = unsafe {
        CallNamedPipeW(name.as_ptr(), request.as_ptr(), request.len() as u32, out, room as u32, &mut done, timeout)
    };
    let error = last(ok);
    (ok, String::from_utf8_lossy(&buffer[..done as usize]).into_owned(), error)
}

/// Serves `rounds` clients: the request comes back in brackets.
fn serve(pipe: Handle, rounds: usize) -> std::thread::JoinHandle<Vec<String>> {
    std::thread::spawn(move || {
        let mut requests = Vec::new();
        for _ in 0..rounds {
            connect(pipe);
            let request = get(pipe, 100).1;
            put(pipe, format!("<{request}>").as_bytes());
            requests.push(request);
            get(pipe, 1); // until the client has gone
            unsafe { DisconnectNamedPipe(pipe) };
        }
        requests
    })
}

fn calls() {
    println!("call nobody: {:?}", call("derp-call-none", "x", 10, 50));
    let pipe = server("derp-call", 0, MESSAGE);
    let serving = serve(pipe, 5);
    println!("call: {:?}", call("derp-call", "first", 100, 5000));
    println!("call: {:?}", call("derp-call", "second", 100, 5000));
    println!("little room: {:?}", call("derp-call", "third", 4, 5000));
    let (mut out, mut done) = ([0u8; 32], 0);
    let ok = unsafe {
        CallNamedPipeA(
            c"\\\\.\\pipe\\derp-call".as_ptr().cast(),
            b"narrow".as_ptr(),
            6,
            out.as_mut_ptr(),
            32,
            &mut done,
            u32::MAX,
        )
    };
    println!("narrow name: {ok} {:?}", String::from_utf8_lossy(&out[..done as usize]));
    println!("no room: {:?}", call("derp-call", "fifth", 0, 5000));
    println!("served: {:?}", serving.join().unwrap_or_default());
    close(pipe);

    let pipe = server("derp-call-busy", 0, MESSAGE);
    let other = client("derp-call-busy", 0);
    println!("busy: {:?}", call("derp-call-busy", "x", 10, 50));
    println!("busy, no wait: {:?}", call("derp-call-busy", "x", 10, 1));
    close(other);
    close(pipe);
    let pipe = server("derp-call-byte", 0, 0);
    println!("a byte pipe: {:?}", call("derp-call-byte", "x", 10, 50));
    close(pipe);
}

fn transactions() {
    let pipe = server("derp-transact", OVERLAPPED, MESSAGE);
    let other = client("derp-transact", OVERLAPPED);
    println!("mode: {:?}", set_mode(other, 2));
    let mut buffer = [0u8; 32];
    let mut start = |ov: &mut Ov, request: &[u8], room: u32| {
        let none = std::ptr::null_mut();
        let ok = unsafe {
            TransactNamedPipe(other, request.as_ptr(), request.len() as u32, buffer.as_mut_ptr(), room, none, ov)
        };
        (ok, last(ok))
    };
    let mut ov = overlapped(0);
    println!("transact: {:?}", start(&mut ov, b"question", 32));
    println!("no answer yet: {} {:?}", completed(&ov), result(other, &mut ov, false));
    let (mut request, mut ro) = ([0u8; 32], overlapped(0));
    let _ = read_start(pipe, &mut request, &mut ro);
    let got = result(pipe, &mut ro, true);
    println!("request: {got:?} {:?}", String::from_utf8_lossy(&request[..got.1 as usize]));
    let _ = write_start(pipe, b"the answer", &mut ro);
    println!("answered: {:?}", result(pipe, &mut ro, true));
    println!("event: {}", unsafe { WaitForSingleObject(ov.event, 5000) });
    println!("reply: {:?}", result(other, &mut ov, true));

    println!("transact: {:?}", start(&mut ov, b"again", 3));
    let _ = write_start(pipe, b"longer", &mut ro);
    println!("answered: {:?}", result(pipe, &mut ro, true));
    println!("little room: {:?}", result(other, &mut ov, true));
    println!("unread data: {:?}", start(&mut ov, b"more", 32));
    println!("unread data: {:?}", result(other, &mut ov, false));
    println!("the rest: {:?}", {
        let mut rest = [0u8; 8];
        let mut ov = overlapped(0);
        let _ = read_start(other, &mut rest, &mut ov);
        (result(other, &mut ov, true), String::from_utf8_lossy(&rest[..3]).into_owned())
    });
    println!("transact: {:?}", start(&mut ov, b"cancelled", 32));
    println!("cancel: {}", unsafe { CancelIoEx(other, &mut *ov) });
    println!("cancelled: {:?}", result(other, &mut ov, true));
    println!("mode: {:?}", set_mode(other, 0));
    println!("byte read mode: {:?}", start(&mut ov, b"bytes", 32));
    println!("byte read mode: {:?}", result(other, &mut ov, false));
    println!("mode: {:?}", set_mode(other, 2));
    println!("transact: {:?}", start(&mut ov, b"last", 32));
    close(pipe);
    println!("broken: {:?}", result(other, &mut ov, true));
    println!("nobody there: {:?}", start(&mut ov, b"hello?", 32));
    println!("nobody there: {:?}", result(other, &mut ov, false));
    close(other);

    // the same without an OVERLAPPED
    let pipe = server("derp-transact-wait", 0, MESSAGE);
    let other = client("derp-transact-wait", 0);
    let transact = |pipe: Handle, request: &[u8]| {
        let (mut out, mut n) = ([0u8; 32], 0);
        let (from, size) = (request.as_ptr(), request.len() as u32);
        let ok = unsafe { TransactNamedPipe(pipe, from, size, out.as_mut_ptr(), 32, &mut n, std::ptr::null_mut()) };
        (ok, last(ok))
    };
    println!("byte read mode: {:?}", transact(other, b"x"));
    println!("mode: {:?}", set_mode(other, 2));
    println!("write: {:?}", put(pipe, b"unread"));
    println!("unread data: {:?}", transact(other, b"x"));
    println!("read: {:?}", get(other, 32));
    println!("bogus handle: {:?}", transact(0xDEAD0, b"x"));
    close(pipe);
    println!("nobody there: {:?}", transact(other, b"x"));
    close(other);
    let pipe = server("derp-transact-wait", 0, MESSAGE);
    println!("listening: {:?}", transact(pipe, b"x"));
    close(pipe);
}

/// Reads and answers of no bytes: a read waits for data, and the data stays.
fn nothing() {
    let pipe = server("derp-zero", OVERLAPPED, MESSAGE);
    let other = client("derp-zero", OVERLAPPED);
    println!("mode: {:?}", set_mode(other, 2));
    let (mut ov, mut wo) = (overlapped(0), overlapped(0));
    let ok = read_start(pipe, &mut [], &mut ov);
    println!("read of nothing: {ok} {} {}", last(ok), completed(&ov));
    let _ = write_start(other, b"here", &mut wo);
    println!("read of nothing: {:?}", result(pipe, &mut ov, true));
    let mut data = [0u8; 8];
    let _ = read_start(pipe, &mut data, &mut ov);
    println!("data: {:?} {:?}", result(pipe, &mut ov, true), String::from_utf8_lossy(&data[..4]));
    let (request, none) = (b"ask", std::ptr::null_mut());
    let ok = unsafe { TransactNamedPipe(other, request.as_ptr(), 3, data.as_mut_ptr(), 0, none, &mut *ov) };
    println!("transact: {ok} {}", last(ok));
    let _ = read_start(pipe, &mut data, &mut wo);
    println!("request: {:?}", result(pipe, &mut wo, true));
    let _ = write_start(pipe, b"reply", &mut wo);
    println!("no room: {:?}", result(other, &mut ov, true));
    let _ = read_start(other, &mut data, &mut ov);
    println!("answer: {:?} {:?}", result(other, &mut ov, true), String::from_utf8_lossy(&data[..5]));
    close(other);
    close(pipe);
}

fn never_waits() {
    let pipe = server("derp-nowait", 0, NOWAIT);
    println!("state: {:?}", state(pipe));
    println!("connect: {:?}", connect(pipe));
    println!("connect: {:?}", connect(pipe));
    println!("read: {:?}, write: {:?}", get(pipe, 10), put(pipe, b"x"));
    let other = client("derp-nowait", 0);
    println!("client: {:?}", state(other));
    println!("connect: {:?}", connect(pipe));
    println!("read: {:?}", get(pipe, 10));
    println!("read nothing: {:?}", get(pipe, 0));
    println!("client writes: {:?}", put(other, b"hello"));
    println!("read: {:?}", get(pipe, 10));
    println!("read: {:?}", get(pipe, 10));
    println!("client mode: {:?} {:?}", set_mode(other, NOWAIT), state(other));
    println!("client reads: {:?}", get(other, 10));
    // the reader takes nothing: the pipe fills up and a write says how much went in
    let mut full = false;
    let block = [7u8; 4096];
    for _ in 0..100 {
        let (ok, done, _) = put(other, &block);
        if ok == 1 && done == 0 {
            full = true;
            break;
        }
    }
    println!("full: {full}");
    close(other);
    println!("still there: {}", get(pipe, 10).0);
    while get(pipe, 65536).0 == 1 {}
    println!("client gone: {:?}, connect {:?}", get(pipe, 10), connect(pipe));
    println!("disconnect: {}", unsafe { DisconnectNamedPipe(pipe) });
    println!("connect: {:?}", connect(pipe));
    println!("connect: {:?}", connect(pipe));
    println!("waits again: {:?} {:?}", set_mode(pipe, 0), state(pipe));
    let waiting = std::thread::spawn(move || {
        let first = connect(pipe);
        (first == (1, 0) || first.1 == 535, get(pipe, 10))
    });
    std::thread::sleep(std::time::Duration::from_millis(50));
    let other = client("derp-nowait", 0);
    std::thread::sleep(std::time::Duration::from_millis(50));
    println!("write: {:?}", put(other, b"slow"));
    println!("server: {:?}", waiting.join().unwrap_or_default());
    close(other);
    close(pipe);

    // messages go in whole or not at all; an overlapped handle does not wait either
    let pipe = server("derp-nowait-message", OVERLAPPED, MESSAGE | NOWAIT);
    let mut ov = overlapped(0);
    let ok = unsafe { ConnectNamedPipe(pipe, &mut *ov) };
    println!("overlapped connect: {ok} {}", last(ok));
    let other = client("derp-nowait-message", 0);
    println!("mode: {:?} {:?}", set_mode(other, 2 | NOWAIT), state(other));
    let mut buffer = [0u8; 32];
    let ok = read_start(pipe, &mut buffer, &mut ov);
    println!("overlapped read: {ok} {}", last(ok));
    println!("write: {:?} {:?}", put(other, b"one"), put(other, b"three"));
    let _ = read_start(pipe, &mut buffer, &mut ov);
    println!("overlapped read: {:?}", result(pipe, &mut ov, true));
    let _ = read_start(pipe, &mut buffer, &mut ov);
    println!("overlapped read: {:?}", result(pipe, &mut ov, true));
    close(other);
    close(pipe);
}

pub fn run() {
    calls();
    transactions();
    never_waits();
    nothing();
    println!("pipecalls: done");
}
