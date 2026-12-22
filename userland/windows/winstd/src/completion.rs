//! `hello-winstd completion`: I/O completion ports with named pipes, files, posted packets and several threads.
//! The output is the same on Windows and on DerpOS.

use crate::overlapped::*;
use crate::procs::{Handle, close, wide};

unsafe extern "system" {
    fn CreateIoCompletionPort(file: Handle, port: Handle, key: usize, threads: u32) -> Handle;
    fn GetQueuedCompletionStatus(port: Handle, bytes: *mut u32, key: *mut usize, ov: *mut *mut Ov, ms: u32) -> i32;
    fn GetQueuedCompletionStatusEx(
        port: Handle,
        entries: *mut Entry,
        count: u32,
        removed: *mut u32,
        ms: u32,
        alertable: i32,
    ) -> i32;
    fn PostQueuedCompletionStatus(port: Handle, bytes: u32, key: usize, ov: *mut Ov) -> i32;
    fn SetFileCompletionNotificationModes(file: Handle, flags: u8) -> i32;
}

/// OVERLAPPED_ENTRY.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Entry {
    key: usize,
    ov: usize,
    internal: usize,
    bytes: u32,
}

fn new_port() -> Handle {
    unsafe { CreateIoCompletionPort(INVALID, 0, 0, 0) }
}

/// The next packet: the answer, the bytes, the key, whether it has the OVERLAPPED `of`, the error.
fn next(port: Handle, ms: u32, of: *const Ov) -> (i32, u32, usize, bool, u32) {
    let (mut bytes, mut key, mut ov) = (77, 77, 77 as *mut Ov);
    let ok = unsafe { GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut ov, ms) };
    let error = last(ok);
    if ok == 0 && ov.is_null() {
        (0, 0, 0, of.is_null(), error)
    } else {
        (ok, bytes, key, ov.cast_const() == of, error)
    }
}

fn attach(file: Handle, port: Handle, key: usize) -> (bool, u32) {
    let answer = unsafe { CreateIoCompletionPort(file, port, key, 0) };
    (answer == port && port != 0, last((answer != 0) as i32))
}

/// Without an event: a port needs none.
fn plain(offset: u32) -> Box<Ov> {
    Box::new(Ov { internal: 0, internal_high: 0, offset, offset_high: 0, event: 0 })
}

fn posted() {
    let port = new_port();
    println!("port: {}", port != 0);
    println!("nothing there: {:?}", next(port, 0, std::ptr::null()));
    println!("nothing comes: {:?}", next(port, 30, std::ptr::null()));
    let mark = 0x1230 as *mut Ov; // the port passes it on without a look
    for n in 1..=3 {
        println!("post: {}", unsafe { PostQueuedCompletionStatus(port, n, n as usize * 10, mark) });
    }
    println!("packet: {:?}", next(port, 0, mark));
    println!("packet: {:?}", next(port, 1000, mark));
    println!("packet: {:?}", next(port, u32::MAX, mark));
    println!("empty again: {:?}", next(port, 0, std::ptr::null()));

    for n in 1..=5 {
        unsafe { PostQueuedCompletionStatus(port, n, n as usize, std::ptr::null_mut()) };
    }
    let mut entries = [Entry::default(); 3];
    let mut removed = 0;
    for _ in 0..3 {
        let ok = unsafe { GetQueuedCompletionStatusEx(port, entries.as_mut_ptr(), 3, &mut removed, 20, 0) };
        let error = last(ok);
        let got = if ok != 0 { &entries[..removed as usize] } else { &[] };
        let got: Vec<_> = got.iter().map(|e| (e.key, e.ov, e.internal, e.bytes)).collect();
        println!("several: {ok} {error} {got:?}");
    }
    let ok = unsafe { GetQueuedCompletionStatusEx(port, entries.as_mut_ptr(), 0, &mut removed, 0, 0) };
    println!("room for none: {ok} {}", last(ok));

    println!("new port on an old one: {:?}", (unsafe { CreateIoCompletionPort(INVALID, port, 0, 0) }, last(0)));
    println!("bogus port: {:?}", next(0xDEAD0, 0, std::ptr::null()));
    let ok = unsafe { PostQueuedCompletionStatus(0xDEAD0, 0, 0, std::ptr::null_mut()) };
    println!("post nowhere: {ok} {}", last(ok));
    close(port);
}

/// A port that is closed while a thread waits for it.
fn closed() {
    let port = new_port();
    let waiter = std::thread::spawn(move || next(port, 5000, std::ptr::null()));
    std::thread::sleep(std::time::Duration::from_millis(100));
    close(port);
    println!("closed under a waiter: {:?}", waiter.join().unwrap_or_default());
}

fn pipes() {
    let port = new_port();
    let (server, client) = pair("derp-port");
    println!("attach: {:?}", attach(server, port, 5));
    println!("attach again: {:?}", attach(server, port, 6));
    println!("attach the client: {:?}", attach(client, port, 7));
    println!("attach nothing: {:?}", attach(0xDEAD0, port, 1));

    let mut buffer = [0u8; 8];
    let (mut read, mut write) = (plain(0), plain(0));
    println!("read: {}", started(read_start(server, &mut buffer, &mut read)));
    println!("not yet: {:?}", next(port, 20, std::ptr::null()));
    println!("write: {}", started(write_start(client, b"hello", &mut write)));
    let mut two = [next(port, 5000, &*read), next(port, 5000, &*read)];
    two.sort();
    println!("both ends: {two:?}");
    println!("text: {:?} {}", String::from_utf8_lossy(&buffer[..5]), completed(&read));

    // done at once: there is a packet all the same
    println!("write: {}", started(write_start(client, b"early", &mut write)));
    println!("written: {:?}", next(port, 5000, &*write));
    println!("read: {}", started(read_start(server, &mut buffer, &mut read)));
    println!("read: {:?} {:?}", next(port, 5000, &*read), String::from_utf8_lossy(&buffer[..5]));

    // an event with its lowest bit set: no packet
    let mut quiet = overlapped(0);
    let event = quiet.event;
    quiet.event |= 1;
    println!("quiet write: {}", started(write_start(client, b"quiet", &mut quiet)));
    println!("event: {}", unsafe { WaitForSingleObject(event, 5000) });
    println!("no packet: {:?}", next(port, 30, std::ptr::null()));
    println!("read: {}", started(read_start(server, &mut buffer, &mut read)));
    println!("read: {:?}", next(port, 5000, &*read));

    println!("read: {}", started(read_start(server, &mut buffer, &mut read)));
    println!("cancel: {}", unsafe { CancelIoEx(server, &mut *read) });
    println!("cancelled: {:?}", next(port, 5000, &*read));

    println!("read: {}", started(read_start(server, &mut buffer, &mut read)));
    close(client);
    println!("broken: {:?}", next(port, 5000, &*read));
    let ok = read_start(server, &mut buffer, &mut read);
    println!("read of a broken pipe: {ok} {}", last(ok));
    println!("a failed start has no packet: {:?}", next(port, 30, std::ptr::null()));
    close(server);
    close(event);

    // nothing for what succeeds at once
    let (server, client) = pair("derp-port-skip");
    println!("attach: {:?}", attach(server, port, 8));
    println!("skip: {}", unsafe { SetFileCompletionNotificationModes(server, 1) });
    let mut done = 0;
    let ok = unsafe { WriteFile(server, b"at once".as_ptr(), 7, &mut done, &mut *write) };
    println!("write: {ok} {done}");
    println!("no packet: {:?}", next(port, 30, std::ptr::null()));
    println!("read: {}", started(read_start(server, &mut buffer, &mut read)));
    let mut other = overlapped(0);
    println!("write: {}", started(write_start(client, b"later", &mut other)));
    println!("a packet for what waited: {:?}", next(port, 5000, &*read));
    for h in [server, client, other.event, port] {
        close(h);
    }
}

fn files() {
    let path = std::env::temp_dir().join("derp-port.tmp");
    let name = wide(&path.to_string_lossy());
    let open = |flags, disposition| unsafe {
        CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), disposition, flags, 0)
    };
    let file = open(OVERLAPPED, CREATE_ALWAYS);
    let port = unsafe { CreateIoCompletionPort(file, 0, 3, 1) };
    println!("a port with a file: {}", port != 0);
    let mut ov = plain(0);
    println!("write: {}", started(write_start(file, b"0123456789", &mut ov)));
    println!("written: {:?}", next(port, 5000, &*ov));
    let mut buffer = [0u8; 16];
    let mut ov = plain(6);
    println!("read: {}", started(read_start(file, &mut buffer, &mut ov)));
    println!("read: {:?} {:?}", next(port, 5000, &*ov), String::from_utf8_lossy(&buffer[..4]));
    close(file);
    let file = open(0, OPEN_EXISTING);
    println!("a file that waits: {:?}", attach(file, port, 4));
    close(file);
    close(port);
    unsafe { DeleteFileW(name.as_ptr()) };
}

/// Four workers and one port: every packet arrives once.
fn workers() {
    let port = new_port();
    let threads: Vec<_> = (0..4)
        .map(|_| {
            std::thread::spawn(move || {
                let (mut sum, mut count) = (0u64, 0u32);
                loop {
                    let packet = next(port, 10_000, std::ptr::null());
                    if packet.0 == 0 || packet.2 == 0 {
                        return (sum, count);
                    }
                    (sum, count) = (sum + packet.1 as u64, count + 1);
                }
            })
        })
        .collect();
    for n in 1..=1000 {
        if unsafe { PostQueuedCompletionStatus(port, n, 1, std::ptr::null_mut()) } == 0 {
            println!("post failed: {}", last(0));
        }
    }
    for _ in 0..4 {
        unsafe { PostQueuedCompletionStatus(port, 0, 0, std::ptr::null_mut()) };
    }
    let all: Vec<_> = threads.into_iter().map(|t| t.join().unwrap_or_default()).collect();
    println!("workers: {} packets, sum {}", all.iter().map(|a| a.1).sum::<u32>(), all.iter().map(|a| a.0).sum::<u64>());
    close(port);
}

/// A thread that only gets errors does not disturb the error codes of another.
fn errors() {
    let port = new_port();
    let other = std::thread::spawn(|| (0..2000).filter(|_| next(0xDEAD0, 0, std::ptr::null()).4 != 6).count());
    let wrong = (0..2000).filter(|_| next(port, 0, std::ptr::null()).4 != 258).count();
    println!("wrong errors: {wrong} {}", other.join().unwrap_or(1));
    close(port);
}

pub fn run() {
    posted();
    closed();
    pipes();
    files();
    workers();
    errors();
    println!("completion: done");
}
