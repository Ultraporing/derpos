//! `hello-winstd pool`: the thread pool (work, timer and wait objects, cleanup groups, `QueueUserWorkItem`) and
//! `SignalObjectAndWait`. The output is the same on Windows and on DerpOS: where a callback could be faster or slower,
//! the program waits for it.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::SeqCst};

type Handle = isize;
type Object = *mut c_void;

unsafe extern "system" {
    fn CreateThreadpoolWork(
        callback: unsafe extern "system" fn(Object, Object, Object),
        ctx: Object,
        env: Object,
    ) -> Object;
    fn SubmitThreadpoolWork(work: Object);
    fn WaitForThreadpoolWorkCallbacks(work: Object, cancel: i32);
    fn CloseThreadpoolWork(work: Object);
    fn CreateThreadpoolTimer(
        callback: unsafe extern "system" fn(Object, Object, Object),
        ctx: Object,
        env: Object,
    ) -> Object;
    fn SetThreadpoolTimer(timer: Object, due: *const i64, period: u32, window: u32);
    fn IsThreadpoolTimerSet(timer: Object) -> i32;
    fn WaitForThreadpoolTimerCallbacks(timer: Object, cancel: i32);
    fn CloseThreadpoolTimer(timer: Object);
    fn CreateThreadpoolWait(
        callback: unsafe extern "system" fn(Object, Object, Object, u32),
        ctx: Object,
        env: Object,
    ) -> Object;
    fn SetThreadpoolWait(wait: Object, handle: Handle, timeout: *const i64);
    fn WaitForThreadpoolWaitCallbacks(wait: Object, cancel: i32);
    fn CloseThreadpoolWait(wait: Object);
    fn CreateThreadpoolCleanupGroup() -> Object;
    fn CloseThreadpoolCleanupGroupMembers(group: Object, cancel: i32, ctx: Object);
    fn CloseThreadpoolCleanupGroup(group: Object);
    fn TrySubmitThreadpoolCallback(
        callback: unsafe extern "system" fn(Object, Object),
        ctx: Object,
        env: Object,
    ) -> i32;
    fn QueueUserWorkItem(function: unsafe extern "system" fn(Object) -> u32, ctx: Object, flags: u32) -> i32;
    fn SetEventWhenCallbackReturns(instance: Object, event: Handle);
    fn CreateEventW(attributes: *const c_void, manual: i32, set: i32, name: *const u16) -> Handle;
    fn SetEvent(handle: Handle) -> i32;
    fn CreateSemaphoreW(attributes: *const c_void, count: i32, maximum: i32, name: *const u16) -> Handle;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    fn SignalObjectAndWait(signal: Handle, wait: Handle, milliseconds: u32, alertable: i32) -> u32;
    fn GetCurrentThreadId() -> u32;
    fn GetLastError() -> u32;
    fn SetLastError(error: u32);
    fn Sleep(milliseconds: u32);
}

static COUNT: AtomicU32 = AtomicU32::new(0);
static OTHER_THREAD: AtomicU32 = AtomicU32::new(0);
static EVENT: AtomicUsize = AtomicUsize::new(0);
static RESULT: AtomicU32 = AtomicU32::new(u32::MAX);

unsafe extern "system" fn count(_instance: Object, _ctx: Object, _work: Object) {
    COUNT.fetch_add(1, SeqCst);
    if unsafe { GetCurrentThreadId() } != MAIN.load(SeqCst) {
        OTHER_THREAD.fetch_add(1, SeqCst);
    }
}

static MAIN: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn count_simple(_instance: Object, _ctx: Object) {
    COUNT.fetch_add(1, SeqCst);
}

unsafe extern "system" fn count_item(ctx: Object) -> u32 {
    COUNT.fetch_add(ctx as u32, SeqCst);
    0
}

unsafe extern "system" fn signal_late(instance: Object, _ctx: Object, _work: Object) {
    unsafe { SetEventWhenCallbackReturns(instance, EVENT.load(SeqCst) as Handle) };
    unsafe { Sleep(60) };
    COUNT.fetch_add(100, SeqCst);
}

unsafe extern "system" fn on_timer(_instance: Object, _ctx: Object, _timer: Object) {
    COUNT.fetch_add(1, SeqCst);
}

unsafe extern "system" fn on_wait(_instance: Object, _ctx: Object, _wait: Object, result: u32) {
    RESULT.store(result, SeqCst);
}

fn wait_until(what: impl Fn() -> bool) -> bool {
    for _ in 0..500 {
        if what() {
            return true;
        }
        unsafe { Sleep(10) };
    }
    false
}

pub fn run() {
    MAIN.store(unsafe { GetCurrentThreadId() }, SeqCst);
    work();
    simple();
    timers();
    waits();
    groups();
    signal();
    println!("pool done");
}

fn work() {
    let work = unsafe { CreateThreadpoolWork(count, std::ptr::null_mut(), std::ptr::null_mut()) };
    println!("work: {}", !work.is_null());
    for _ in 0..5 {
        unsafe { SubmitThreadpoolWork(work) };
    }
    unsafe { WaitForThreadpoolWorkCallbacks(work, 0) };
    println!("five callbacks: {} on other threads: {}", COUNT.load(SeqCst), OTHER_THREAD.load(SeqCst));
    unsafe { CloseThreadpoolWork(work) };

    // a callback that sets an event when it returns: only after its last statement
    COUNT.store(0, SeqCst);
    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    EVENT.store(event as usize, SeqCst);
    let late = unsafe { CreateThreadpoolWork(signal_late, std::ptr::null_mut(), std::ptr::null_mut()) };
    unsafe { SubmitThreadpoolWork(late) };
    println!("event when returned: {} count {}", unsafe { WaitForSingleObject(event, 5000) }, COUNT.load(SeqCst));
    unsafe { WaitForThreadpoolWorkCallbacks(late, 0) };
    unsafe { CloseThreadpoolWork(late) };
}

fn simple() {
    COUNT.store(0, SeqCst);
    let tried = unsafe { TrySubmitThreadpoolCallback(count_simple, std::ptr::null_mut(), std::ptr::null_mut()) };
    let queued = unsafe { QueueUserWorkItem(count_item, 10 as Object, 0) };
    println!("try submit: {tried} queue user work item: {queued}");
    println!("both ran: {}", wait_until(|| COUNT.load(SeqCst) == 11));
}

fn timers() {
    COUNT.store(0, SeqCst);
    let timer = unsafe { CreateThreadpoolTimer(on_timer, std::ptr::null_mut(), std::ptr::null_mut()) };
    println!("timer: {} set before: {}", !timer.is_null(), unsafe { IsThreadpoolTimerSet(timer) });
    let due = -500_000i64; // 50 ms from now
    unsafe { SetThreadpoolTimer(timer, &due, 0, 0) };
    println!("set: {} fired yet: {}", unsafe { IsThreadpoolTimerSet(timer) }, COUNT.load(SeqCst));
    println!("fired once: {}", wait_until(|| COUNT.load(SeqCst) == 1));
    unsafe { Sleep(120) };
    println!("only once: {}", COUNT.load(SeqCst));
    unsafe { WaitForThreadpoolTimerCallbacks(timer, 0) };

    COUNT.store(0, SeqCst);
    let first = -300_000i64;
    unsafe { SetThreadpoolTimer(timer, &first, 40, 0) };
    println!("periodic: {}", wait_until(|| COUNT.load(SeqCst) >= 3));
    unsafe { SetThreadpoolTimer(timer, std::ptr::null(), 0, 0) };
    unsafe { WaitForThreadpoolTimerCallbacks(timer, 1) };
    let stopped = COUNT.load(SeqCst);
    unsafe { Sleep(150) };
    println!("cancelled: {} set: {}", COUNT.load(SeqCst) == stopped, unsafe { IsThreadpoolTimerSet(timer) });
    unsafe { CloseThreadpoolTimer(timer) };
}

fn waits() {
    let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
    let wait = unsafe { CreateThreadpoolWait(on_wait, std::ptr::null_mut(), std::ptr::null_mut()) };
    println!("wait: {}", !wait.is_null());
    unsafe { SetThreadpoolWait(wait, event, std::ptr::null()) };
    unsafe { SetEvent(event) };
    println!("signalled: {}", wait_until(|| RESULT.load(SeqCst) != u32::MAX));
    println!("result: {} event taken: {:x}", RESULT.load(SeqCst), unsafe { WaitForSingleObject(event, 0) });
    unsafe { WaitForThreadpoolWaitCallbacks(wait, 0) };

    // a wait is over once it called back: set again for the timeout
    RESULT.store(u32::MAX, SeqCst);
    let timeout = -300_000i64;
    unsafe { SetThreadpoolWait(wait, event, &timeout) };
    println!("timed out: {}", wait_until(|| RESULT.load(SeqCst) != u32::MAX));
    println!("result: {:x}", RESULT.load(SeqCst));
    unsafe { WaitForThreadpoolWaitCallbacks(wait, 0) };

    // taken back before it was signalled: no callback
    RESULT.store(u32::MAX, SeqCst);
    unsafe { SetThreadpoolWait(wait, event, std::ptr::null()) };
    unsafe { SetThreadpoolWait(wait, 0, std::ptr::null()) };
    unsafe { SetEvent(event) };
    unsafe { Sleep(150) };
    println!("cancelled: {:x} event still set: {:x}", RESULT.load(SeqCst), unsafe { WaitForSingleObject(event, 0) });
    unsafe { CloseThreadpoolWait(wait) };
}

/// The part of `TP_CALLBACK_ENVIRON` that names the cleanup group.
#[repr(C)]
struct Environment {
    version: u32,
    pool: usize,
    group: usize,
    rest: [usize; 7],
}

fn groups() {
    COUNT.store(0, SeqCst);
    let group = unsafe { CreateThreadpoolCleanupGroup() };
    let mut env = Environment { version: 3, pool: 0, group: group as usize, rest: [0; 7] };
    let environment = (&raw mut env).cast::<c_void>();
    let works: Vec<Object> =
        (0..3).map(|_| unsafe { CreateThreadpoolWork(count, std::ptr::null_mut(), environment) }).collect();
    for work in &works {
        unsafe { SubmitThreadpoolWork(*work) };
    }
    unsafe { CloseThreadpoolCleanupGroupMembers(group, 0, std::ptr::null_mut()) };
    println!("group: {} count {}", !group.is_null(), COUNT.load(SeqCst));
    unsafe { CloseThreadpoolCleanupGroup(group) };
}

fn signal() {
    let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
    let semaphore = unsafe { CreateSemaphoreW(std::ptr::null(), 0, 2, std::ptr::null()) };
    // the semaphore is released and then waited for: it is free at once
    println!("semaphore: {}", unsafe { SignalObjectAndWait(semaphore, semaphore, 1000, 0) });
    println!("event: {:x}", unsafe { SignalObjectAndWait(event, event, 1000, 0) });
    let other = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
    println!("timeout: {:x} event set: {:x}", unsafe { SignalObjectAndWait(event, other, 50, 0) }, unsafe {
        WaitForSingleObject(event, 0)
    });
    unsafe { SetLastError(0) };
    let failed = unsafe { SignalObjectAndWait(0, other, 50, 0) };
    println!("no handle: {failed:x} {}", unsafe { GetLastError() });
    // a semaphore at its maximum cannot be released again
    unsafe { SetLastError(0) };
    let full = unsafe { CreateSemaphoreW(std::ptr::null(), 2, 2, std::ptr::null()) };
    let failed = unsafe { SignalObjectAndWait(full, other, 50, 0) };
    println!("full semaphore: {failed:x} {}", unsafe { GetLastError() });
}

/// A timer and a wait as the first and only pool objects: no work item was ever queued, the pool must still run them.
pub fn alone() {
    let timer = unsafe { CreateThreadpoolTimer(on_timer, std::ptr::null_mut(), std::ptr::null_mut()) };
    let due = -300_000i64;
    unsafe { SetThreadpoolTimer(timer, &due, 0, 0) };
    println!("timer alone: {}", wait_until(|| COUNT.load(SeqCst) == 1));
    unsafe { WaitForThreadpoolTimerCallbacks(timer, 0) };
    unsafe { CloseThreadpoolTimer(timer) };
    let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
    let wait = unsafe { CreateThreadpoolWait(on_wait, std::ptr::null_mut(), std::ptr::null_mut()) };
    unsafe { SetThreadpoolWait(wait, event, std::ptr::null()) };
    unsafe { SetEvent(event) };
    println!("wait alone: {} result {}", wait_until(|| RESULT.load(SeqCst) != u32::MAX), RESULT.load(SeqCst));
    unsafe { WaitForThreadpoolWaitCallbacks(wait, 0) };
    unsafe { CloseThreadpoolWait(wait) };
    println!("pool alone done");
}

/// Handles and callbacks that are no good, for DerpOS only (Windows would fault): they must do no harm.
pub fn forged() {
    let wrong = 0x7300_0000_0010usize as Object;
    unsafe {
        SubmitThreadpoolWork(wrong);
        WaitForThreadpoolWorkCallbacks(wrong, 1);
        CloseThreadpoolWork(wrong);
        CloseThreadpoolWork(wrong);
        SetThreadpoolTimer(wrong, std::ptr::null(), 0, 0);
        SetThreadpoolTimer(wrong, 8 as *const i64, 0, 0);
        SetThreadpoolWait(wrong, 5, std::ptr::null());
        CloseThreadpoolCleanupGroupMembers(wrong, 1, std::ptr::null_mut());
        println!("forged handles: {}", IsThreadpoolTimerSet(wrong));
        let nowhere = std::mem::transmute::<usize, unsafe extern "system" fn(Object, Object, Object)>(8);
        println!(
            "callback nowhere: {}",
            CreateThreadpoolWork(nowhere, std::ptr::null_mut(), std::ptr::null_mut()).is_null()
        );
        let work = CreateThreadpoolWork(count, std::ptr::null_mut(), 16 as Object);
        SubmitThreadpoolWork(work);
        WaitForThreadpoolWorkCallbacks(work, 0);
        CloseThreadpoolWork(work);
        // closed twice, and used after closing
        CloseThreadpoolWork(work);
        SubmitThreadpoolWork(work);
        let wait = CreateThreadpoolWait(on_wait, std::ptr::null_mut(), std::ptr::null_mut());
        SetThreadpoolWait(wait, -1, 8 as *const i64);
        SetThreadpoolWait(wait, 0x1234_5678, std::ptr::null());
        Sleep(100);
        CloseThreadpoolWait(wait);
        println!("signal wrong objects: {:x}", SignalObjectAndWait(0x1234_5678, 0x1234_5678, 10, 0));
    }
    println!("pool forged done, work ran {}", COUNT.load(SeqCst));
}
