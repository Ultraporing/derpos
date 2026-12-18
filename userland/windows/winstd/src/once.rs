//! `hello-winstd once`: one-time initialization (`InitOnce...`) and the event tracing functions, which programs call
//! and which DerpOS accepts without tracing anything.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};

type Callback = unsafe extern "system" fn(*mut usize, *mut c_void, *mut usize) -> i32;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn InitOnceInitialize(once: *mut usize);
    fn InitOnceExecuteOnce(once: *mut usize, call: Callback, parameter: *mut c_void, context: *mut usize) -> i32;
    fn InitOnceBeginInitialize(once: *mut usize, flags: u32, pending: *mut i32, context: *mut usize) -> i32;
    fn InitOnceComplete(once: *mut usize, flags: u32, context: usize) -> i32;
    fn GetLastError() -> u32;
    fn SetLastError(code: u32);
    fn Sleep(milliseconds: u32);
    fn CreateWaitableTimerExW(attributes: usize, name: *const u16, flags: u32, access: u32) -> usize;
    fn SetWaitableTimer(timer: usize, due: *const i64, period: i32, routine: usize, arg: usize, resume: i32) -> i32;
    fn CancelWaitableTimer(timer: usize) -> i32;
    fn WaitForSingleObject(handle: isize, milliseconds: u32) -> u32;
    fn CloseHandle(handle: isize) -> i32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn EventRegister(provider: *const [u8; 16], callback: usize, context: usize, handle: *mut u64) -> u32;
    fn EventWrite(handle: u64, event: *const [u8; 16], count: u32, data: usize) -> u32;
    fn EventUnregister(handle: u64) -> u32;
}

const CHECK_ONLY: u32 = 1;
const ASYNC: u32 = 2;
const FAILED: u32 = 4;

static CALLS: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn set(_once: *mut usize, parameter: *mut c_void, context: *mut usize) -> i32 {
    CALLS.fetch_add(1, Ordering::SeqCst);
    unsafe { Sleep(30) };
    unsafe { *context = 0x1230 };
    parameter.is_null() as i32
}

fn execute(once: &mut usize, parameter: usize) -> String {
    let mut context = 0;
    unsafe { SetLastError(0) };
    let ok = unsafe { InitOnceExecuteOnce(once, set, parameter as *mut c_void, &mut context) };
    format!("{ok} {context:x} calls {}", CALLS.load(Ordering::SeqCst))
}

fn begin(once: &mut usize, flags: u32) -> String {
    let (mut pending, mut context) = (-1, 0x44);
    unsafe { SetLastError(0) };
    let ok = unsafe { InitOnceBeginInitialize(once, flags, &mut pending, &mut context) };
    let error = if ok == 0 { unsafe { GetLastError() } } else { 0 };
    format!("{ok} {pending} {context:x} {error}")
}

fn complete(once: &mut usize, flags: u32, context: usize) -> String {
    unsafe { SetLastError(0) };
    let ok = unsafe { InitOnceComplete(once, flags, context) };
    format!("{ok} {}", if ok == 0 { unsafe { GetLastError() } } else { 0 })
}

pub fn run() {
    let mut once = 0;
    println!("failing: {}", execute(&mut once, 1));
    println!("first: {}", execute(&mut once, 0));
    println!("again: {}", execute(&mut once, 1));

    let mut once = 7;
    unsafe { InitOnceInitialize(&mut once) };
    println!("check before: {}", begin(&mut once, CHECK_ONLY));
    println!("complete unstarted: {}", complete(&mut once, 0, 0));
    println!("begin: {}", begin(&mut once, 0));
    println!("fail: {}", complete(&mut once, FAILED, 0));
    println!("begin after failure: {}", begin(&mut once, 0));
    println!("unaligned context: {}", complete(&mut once, 0, 0x101));
    println!("complete: {}", complete(&mut once, 0, 0x500));
    println!("begin when done: {}", begin(&mut once, 0));
    println!("check when done: {}", begin(&mut once, CHECK_ONLY));
    println!("complete twice: {}", complete(&mut once, 0, 0));

    let mut once = 0;
    println!("async: {}", begin(&mut once, ASYNC));
    println!("async again: {}", begin(&mut once, ASYNC));
    println!("async done: {}", complete(&mut once, ASYNC, 0x80));
    println!("async late: {}", complete(&mut once, ASYNC, 0x90));
    println!("async check: {}", begin(&mut once, CHECK_ONLY));

    // eight threads, one call: the others wait for it
    static mut SHARED: usize = 0;
    CALLS.store(0, Ordering::SeqCst);
    let threads: Vec<_> =
        (0..8).map(|_| std::thread::spawn(|| execute(unsafe { &mut *(&raw mut SHARED) }, 0))).collect();
    let answers: Vec<String> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    println!("threads: {}", answers.iter().all(|a| a == "1 1230 calls 1"));

    let (provider, event) = ([7u8; 16], [0u8; 16]);
    let mut handle = 0;
    let registered = unsafe { EventRegister(&provider, 0, 0, &mut handle) };
    let written = unsafe { EventWrite(handle, &event, 0, 0) };
    println!("events: {registered} {} {written} {}", handle != 0, unsafe { EventUnregister(handle) });
    timers();
    println!("once done");
}

fn timers() {
    const MANUAL: u32 = 1;
    const ALL: u32 = 0x1F0003;
    let waited = |timer, milliseconds| unsafe { WaitForSingleObject(timer as isize, milliseconds) };
    let set = |timer, due: i64, period| unsafe { SetWaitableTimer(timer, &due, period, 0, 0, 0) };
    for flags in [0, MANUAL] {
        let timer = unsafe { CreateWaitableTimerExW(0, std::ptr::null(), flags, ALL) };
        print!("timer {flags}: {} unset {:x}", timer != 0, waited(timer, 30));
        print!(" set {} early {:x}", set(timer, -600_000, 0), waited(timer, 0));
        println!(" fired {:x} again {:x}", waited(timer, 5000), waited(timer, 0));
        let cancelled = set(timer, -500_000, 0) != 0 && unsafe { CancelWaitableTimer(timer) } != 0;
        println!("cancelled {cancelled} {:x}", waited(timer, 200));
        println!("past {} {:x}", set(timer, 1, 0), waited(timer, 1000));
        println!("periodic {} {:x} {:x}", set(timer, -200_000, 30), waited(timer, 5000), waited(timer, 5000));
        unsafe { CloseHandle(timer as isize) };
    }
    let before = std::time::Instant::now();
    std::thread::sleep(std::time::Duration::from_millis(120));
    println!("slept: {}", before.elapsed().as_millis() >= 100);
}
