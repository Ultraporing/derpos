//! `hello-winstd portforged`: completion ports and routines with addresses, handles and numbers no honest program
//! would use. Only for DerpOS: Windows ends such a program earlier.

use crate::completion::Entry;
use crate::overlapped::*;
use crate::procs::{Handle, close};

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
    fn ReadFileEx(
        file: Handle,
        buffer: *mut u8,
        size: u32,
        ov: *mut Ov,
        routine: Option<extern "system" fn(u32, u32, *mut Ov)>,
    ) -> i32;
    fn QueueUserAPC(function: extern "system" fn(usize), thread: Handle, data: usize) -> u32;
    fn GetCurrentThread() -> Handle;
    fn SleepEx(ms: u32, alertable: i32) -> u32;
}

const NOWHERE: usize = 0xFFFF_8000_0000_1000;

extern "system" fn nothing(_: usize) {}

pub fn run() {
    let port = unsafe { CreateIoCompletionPort(INVALID, 0, 0, 0) };
    // a copy of the port's block, with its tag: no port of the kernel's list
    let mut copy = unsafe { *((port as usize - 8) as *const [usize; 5]) };
    let forged = &raw mut copy[1] as Handle;
    let (mut bytes, mut key, mut ov) = (0, 0, std::ptr::null_mut());
    let ok = unsafe { GetQueuedCompletionStatus(forged, &mut bytes, &mut key, &mut ov, 0) };
    println!("forged port: {ok} {}", last(ok));
    unsafe { PostQueuedCompletionStatus(port, 1, 1, NOWHERE as *mut Ov) };
    for bad in [0, 8, NOWHERE, usize::MAX - 3] {
        let one = unsafe { GetQueuedCompletionStatus(port, bad as *mut u32, &mut key, &mut ov, 0) };
        let error = last(one);
        let two = unsafe { GetQueuedCompletionStatusEx(port, bad as *mut Entry, u32::MAX, &mut bytes, 0, 1) };
        println!("bad address: {one} {error} {two} {}", last(two));
    }
    let ok = unsafe { GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut ov, 0) };
    println!("the packet is still there: {ok} {:x}", ov as usize);

    let posted = (0..100_000).take_while(|_| unsafe { PostQueuedCompletionStatus(port, 0, 0, ov) } != 0).count();
    println!("posts end: {} {}", posted < 100_000, last(0));
    let ports = (0..1000).take_while(|_| unsafe { CreateIoCompletionPort(INVALID, 0, 0, 0) } != 0).count();
    println!("ports end: {} {}", ports < 1000, last(0));
    close(port);
    let me = unsafe { GetCurrentThread() };
    let queued = (0..100_000).take_while(|_| unsafe { QueueUserAPC(nothing, me, 0) } != 0).count();
    println!("routines end: {} {}", queued < 100_000, last(0));
    println!("they run: {}", unsafe { SleepEx(0, 1) });

    let (server, client) = pair("derp-forged");
    let mut byte = [0u8; 1];
    let ok = unsafe { ReadFileEx(server, byte.as_mut_ptr(), 1, NOWHERE as *mut Ov, None) };
    println!("no routine: {ok} {}", last(ok));
    let nowhere = unsafe { std::mem::transmute::<usize, extern "system" fn(u32, u32, *mut Ov)>(NOWHERE) };
    let ok = unsafe { ReadFileEx(server, byte.as_mut_ptr(), 1, NOWHERE as *mut Ov, Some(nowhere)) };
    println!("overlapped nowhere: {ok} {}", last(ok));
    let mut ov = overlapped(0);
    println!("read: {}", unsafe { ReadFileEx(server, byte.as_mut_ptr(), 1, &mut *ov, Some(nowhere)) });
    close(client);
    println!("a routine nowhere");
    unsafe { SleepEx(1000, 1) };
    println!("still here");
}
