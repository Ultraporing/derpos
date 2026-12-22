//! `hello-winstd alertable SELF`: ReadFileEx, WriteFileEx and QueueUserAPC: routines that run while their thread waits
//! alertably, and a talk with a child through `std::process` (std reads and writes such pipes with them).
//! The output is the same on Windows and on DerpOS.

use crate::completion::Entry;
use crate::overlapped::*;
use crate::procs::{Handle, close, wide};
use std::cell::RefCell;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};

type Routine = extern "system" fn(u32, u32, *mut Ov);

unsafe extern "system" {
    fn ReadFileEx(file: Handle, buffer: *mut u8, size: u32, ov: *mut Ov, routine: Option<Routine>) -> i32;
    fn WriteFileEx(file: Handle, buffer: *const u8, size: u32, ov: *mut Ov, routine: Option<Routine>) -> i32;
    fn SleepEx(ms: u32, alertable: i32) -> u32;
    fn WaitForSingleObjectEx(handle: Handle, ms: u32, alertable: i32) -> u32;
    fn WaitForMultipleObjectsEx(count: u32, handles: *const Handle, all: i32, ms: u32, alertable: i32) -> u32;
    fn SignalObjectAndWait(signal: Handle, wait: Handle, ms: u32, alertable: i32) -> u32;
    fn QueueUserAPC(function: extern "system" fn(usize), thread: Handle, data: usize) -> u32;
    fn GetCurrentThread() -> Handle;
    fn CreateIoCompletionPort(file: Handle, port: Handle, key: usize, threads: u32) -> Handle;
    fn GetQueuedCompletionStatusEx(
        port: Handle,
        entries: *mut Entry,
        count: u32,
        removed: *mut u32,
        ms: u32,
        alertable: i32,
    ) -> i32;
}

thread_local! {
    static SEEN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn note(text: String) {
    SEEN.with(|s| s.borrow_mut().push(text));
}

/// What the routines of this thread noted since the last look.
fn seen() -> Vec<String> {
    SEEN.with(|s| std::mem::take(&mut *s.borrow_mut()))
}

/// The program may use `hEvent` as it likes: here it is a number to tell the operations apart.
extern "system" fn done(error: u32, bytes: u32, ov: *mut Ov) {
    let number = unsafe { (*ov).event };
    note(format!("#{number}: error {error}, {bytes} bytes"));
}

extern "system" fn apc(data: usize) {
    note(format!("apc {data}"));
}

/// Waits itself, with another routine queued: that one runs inside.
extern "system" fn nested(data: usize) {
    note(format!("nested {data} begins"));
    unsafe { QueueUserAPC(apc, GetCurrentThread(), data + 1) };
    let slept = unsafe { SleepEx(1000, 1) };
    note(format!("nested {data} ends, slept {slept}"));
}

fn numbered(number: Handle, offset: u32) -> Box<Ov> {
    Box::new(Ov { internal: 0, internal_high: 0, offset, offset_high: 0, event: number })
}

fn sleep() -> u32 {
    unsafe { SleepEx(5000, 1) }
}

fn queued() {
    let me = unsafe { GetCurrentThread() };
    println!("nothing queued: {} {:?}", unsafe { SleepEx(20, 1) }, seen());
    for n in 1..=3 {
        println!("queue: {}", unsafe { QueueUserAPC(apc, me, n) } != 0);
    }
    println!("a plain sleep: {} {:?}", unsafe { SleepEx(20, 0) }, seen());
    println!("alertable: {} {:?}", sleep(), seen());
    println!("queue: {}", unsafe { QueueUserAPC(nested, me, 7) } != 0);
    println!("nested: {} {:?}", sleep(), seen());

    let event = overlapped(0).event;
    unsafe { QueueUserAPC(apc, me, 4) };
    println!("one object: {:#x} {:?}", unsafe { WaitForSingleObjectEx(event, 5000, 1) }, seen());
    println!("again: {:#x} {:?}", unsafe { WaitForSingleObjectEx(event, 20, 1) }, seen());
    unsafe { QueueUserAPC(apc, me, 5) };
    let both = [event, overlapped(0).event];
    println!("two objects: {:#x} {:?}", unsafe { WaitForMultipleObjectsEx(2, both.as_ptr(), 0, 5000, 1) }, seen());
    unsafe { QueueUserAPC(apc, me, 6) };
    println!("signal and wait: {:#x} {:?}", unsafe { SignalObjectAndWait(both[1], event, 5000, 1) }, seen());
    let port = unsafe { CreateIoCompletionPort(INVALID, 0, 0, 0) };
    unsafe { QueueUserAPC(apc, me, 8) };
    let (mut entries, mut removed) = ([Entry::default()], 0);
    let ok = unsafe { GetQueuedCompletionStatusEx(port, entries.as_mut_ptr(), 1, &mut removed, 5000, 1) };
    println!("a port: {ok} {} {:?}", last(ok), seen());
    println!("queue for no thread: {}", unsafe { QueueUserAPC(apc, event, 1) });
    for h in [both[0], both[1], port] {
        close(h);
    }

    // for a thread that sleeps already
    use std::os::windows::io::AsRawHandle;
    let sleeper = std::thread::spawn(|| (sleep(), seen()));
    std::thread::sleep(std::time::Duration::from_millis(100));
    let ok = unsafe { QueueUserAPC(apc, sleeper.as_raw_handle() as Handle, 9) } != 0;
    println!("another thread: {ok} {:?} {:?}", sleeper.join().unwrap_or_default(), seen());
}

fn pipes() {
    let (server, client) = pair("derp-alert");
    let (mut one, mut two) = ([0u8; 5], [0u8; 5]);
    let (mut first, mut second) = (numbered(1, 0), numbered(2, 0));
    println!("read: {}", unsafe { ReadFileEx(server, one.as_mut_ptr(), 5, &mut *first, Some(done)) });
    println!("read: {}", unsafe { ReadFileEx(server, two.as_mut_ptr(), 5, &mut *second, Some(done)) });
    println!("nothing yet: {} {:?}", unsafe { SleepEx(30, 1) }, seen());
    let mut write = numbered(3, 0);
    println!("write: {}", unsafe { WriteFileEx(client, b"helloworld".as_ptr(), 5, &mut *write, Some(done)) });
    println!("not before a wait: {:?}", seen());
    let (mut waits, mut all) = (0, Vec::new());
    while all.len() < 2 && waits < 5 {
        waits += (sleep() != 192) as u32;
        all.extend(seen());
    }
    all.sort();
    println!("done: {waits} {all:?} {:?}", String::from_utf8_lossy(&one));
    println!("write: {}", unsafe { WriteFileEx(client, b"world".as_ptr(), 5, &mut *write, Some(done)) });
    while all.len() < 4 && waits < 5 {
        waits += (sleep() != 192) as u32;
        all.extend(seen());
    }
    all.sort();
    println!("done: {waits} {all:?} {:?}", String::from_utf8_lossy(&two));

    println!("read: {}", unsafe { ReadFileEx(server, one.as_mut_ptr(), 5, &mut *first, Some(done)) });
    println!("cancel: {}", unsafe { CancelIoEx(server, &mut *first) });
    println!("cancelled: {} {:?}", sleep(), seen());
    println!("read: {}", unsafe { ReadFileEx(server, one.as_mut_ptr(), 5, &mut *first, Some(done)) });
    close(client);
    println!("broken: {} {:?}", sleep(), seen());
    let ok = unsafe { ReadFileEx(server, one.as_mut_ptr(), 5, &mut *first, Some(done)) };
    println!("a failed start: {ok} {}", last(ok));
    println!("has no routine: {} {:?}", unsafe { SleepEx(20, 1) }, seen());
    let ok = unsafe { ReadFileEx(0xDEAD0, one.as_mut_ptr(), 5, &mut *first, Some(done)) };
    println!("bogus handle: {ok} {}", last(ok));
    close(server);

    // a file has a routine or a port
    let (server, client) = pair("derp-alert-port");
    let port = unsafe { CreateIoCompletionPort(server, 0, 1, 0) };
    let ok = unsafe { ReadFileEx(server, one.as_mut_ptr(), 5, &mut *first, Some(done)) };
    println!("with a port: {ok} {}", last(ok));
    for h in [server, client, port] {
        close(h);
    }
}

fn files() {
    let path = std::env::temp_dir().join("derp-alert.tmp");
    let name = wide(&path.to_string_lossy());
    let file = unsafe {
        CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), CREATE_ALWAYS, OVERLAPPED, 0)
    };
    let mut ov = numbered(4, 0);
    println!("write: {}", unsafe { WriteFileEx(file, b"0123456789".as_ptr(), 10, &mut *ov, Some(done)) });
    println!("written: {} {:?}", sleep(), seen());
    let (mut buffer, mut ov) = ([0u8; 16], numbered(5, 7));
    println!("read: {}", unsafe { ReadFileEx(file, buffer.as_mut_ptr(), 16, &mut *ov, Some(done)) });
    println!("read: {} {:?} {:?}", sleep(), seen(), String::from_utf8_lossy(&buffer[..3]));
    close(file);
    unsafe { DeleteFileW(name.as_ptr()) };
}

fn talk(program: &str) -> std::io::Result<()> {
    let mut child = Command::new(program).arg("echochild").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let mut input = child.stdin.take().ok_or(std::io::ErrorKind::BrokenPipe)?;
    let mut output = BufReader::new(child.stdout.take().ok_or(std::io::ErrorKind::BrokenPipe)?);
    for word in ["one", "two"] {
        writeln!(input, "{word}")?;
        let mut line = String::new();
        output.read_line(&mut line)?;
        println!("said {word:?}, heard {:?}", line.trim_end());
    }
    drop(input);
    let mut rest = String::new();
    output.read_to_string(&mut rest)?;
    println!("rest: {:?}, status {:?}", rest.trim_end(), child.wait()?.code());
    Ok(())
}

/// The other side of `talk`.
pub fn echo_child() {
    for line in std::io::stdin().lines().map_while(Result::ok) {
        println!("<{line}>");
    }
    println!("end of input");
    std::process::exit(4);
}

pub fn run(program: &str) {
    queued();
    pipes();
    files();
    if let Err(e) = talk(program) {
        println!("talk failed: {e}");
    }
    println!("alertable: done");
}
