//! `hello-winstd sync`: events, semaphores, mutexes, waits and thread control. The output is the same on Windows and
//! on DerpOS and does not depend on timing: where a thread could be faster, the program waits for it.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

type Handle = isize;

unsafe extern "system" {
    fn CreateEventW(attributes: *const c_void, manual: i32, set: i32, name: *const u16) -> Handle;
    fn SetEvent(handle: Handle) -> i32;
    fn ResetEvent(handle: Handle) -> i32;
    fn CreateSemaphoreW(attributes: *const c_void, count: i32, maximum: i32, name: *const u16) -> Handle;
    fn ReleaseSemaphore(handle: Handle, count: i32, previous: *mut i32) -> i32;
    fn CreateMutexW(attributes: *const c_void, owned: i32, name: *const u16) -> Handle;
    fn ReleaseMutex(handle: Handle) -> i32;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    fn WaitForMultipleObjects(count: u32, handles: *const Handle, all: i32, milliseconds: u32) -> u32;
    fn CreateThread(
        attributes: *const c_void,
        stack: usize,
        start: extern "system" fn(usize) -> u32,
        parameter: usize,
        flags: u32,
        id: *mut u32,
    ) -> Handle;
    fn ResumeThread(thread: Handle) -> u32;
    fn GetExitCodeThread(thread: Handle, code: *mut u32) -> i32;
    fn SetThreadPriority(thread: Handle, priority: i32) -> i32;
    fn GetThreadPriority(thread: Handle) -> i32;
    fn GetCurrentThread() -> Handle;
    fn GetCurrentProcess() -> Handle;
    fn DuplicateHandle(
        from: Handle,
        handle: Handle,
        to: Handle,
        new: *mut Handle,
        access: u32,
        inherit: i32,
        options: u32,
    ) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn Sleep(milliseconds: u32);
    fn GetLastError() -> u32;
    fn SetLastError(error: u32);
    fn GetStdHandle(which: u32) -> Handle;
    fn ExitThread(code: u32) -> !;
}

const INFINITE: u32 = u32::MAX;
const CREATE_SUSPENDED: u32 = 4;

/// What the threads did, in the order they did it.
static DONE: AtomicU32 = AtomicU32::new(0);

fn wait(handle: Handle, milliseconds: u32) -> u32 {
    unsafe { WaitForSingleObject(handle, milliseconds) }
}

fn start(entry: extern "system" fn(usize) -> u32, parameter: usize, flags: u32) -> Handle {
    let mut id = 0;
    unsafe { CreateThread(std::ptr::null(), 0, entry, parameter, flags, &mut id) }
}

fn exit_code(thread: Handle) -> u32 {
    let mut code = 0;
    unsafe { GetExitCodeThread(thread, &mut code) };
    code
}

/// Waits for the event given, counts itself and ends with 40 plus its number.
extern "system" fn waiter(event: usize) -> u32 {
    wait(event as Handle, INFINITE);
    40 + DONE.fetch_add(1, SeqCst)
}

extern "system" fn marker(value: usize) -> u32 {
    DONE.store(value as u32, SeqCst);
    7
}

/// Takes the mutex and ends without giving it back.
extern "system" fn keeper(mutex: usize) -> u32 {
    wait(mutex as Handle, INFINITE)
}

fn events() {
    unsafe {
        let auto = CreateEventW(std::ptr::null(), 0, 0, std::ptr::null());
        println!("unset event: {}", wait(auto, 0));
        SetEvent(auto);
        println!("auto reset: {} {}", wait(auto, 0), wait(auto, 10));
        let manual = CreateEventW(std::ptr::null(), 1, 1, std::ptr::null());
        println!("manual: {} {}", wait(manual, 0), wait(manual, 0));
        ResetEvent(manual);
        println!("after reset: {}", wait(manual, 0));

        // one signal lets one of two waiting threads go on
        DONE.store(0, SeqCst);
        let threads = [start(waiter, auto as usize, 0), start(waiter, auto as usize, 0)];
        println!("still waiting: {}", WaitForMultipleObjects(2, threads.as_ptr(), 0, 50));
        SetEvent(auto);
        let first = WaitForMultipleObjects(2, threads.as_ptr(), 0, INFINITE);
        println!("one released: {}", wait(threads[1 - first as usize], 50));
        println!("running: {}", exit_code(threads[1 - first as usize]));
        SetEvent(auto);
        println!("both: {}", WaitForMultipleObjects(2, threads.as_ptr(), 1, INFINITE));
        println!("codes: {}", exit_code(threads[0]) + exit_code(threads[1]));

        let events = [CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()), auto];
        SetEvent(events[1]);
        println!("any: {}", WaitForMultipleObjects(2, events.as_ptr(), 0, 0));
        SetEvent(events[1]);
        println!("all, one missing: {}", WaitForMultipleObjects(2, events.as_ptr(), 1, 10));
        println!("kept: {}", wait(events[1], 0));
        for handle in threads.into_iter().chain([manual, events[0], auto]) {
            CloseHandle(handle);
        }
    }
}

fn semaphores_and_mutexes() {
    unsafe {
        let semaphore = CreateSemaphoreW(std::ptr::null(), 1, 2, std::ptr::null());
        println!("semaphore: {} {}", wait(semaphore, 0), wait(semaphore, 0));
        let mut previous = -1;
        let ok = ReleaseSemaphore(semaphore, 2, &mut previous);
        println!("release 2: {ok} {previous}");
        let ok = ReleaseSemaphore(semaphore, 1, &mut previous);
        println!("too many: {ok} {}", GetLastError());
        println!("taken: {} {} {}", wait(semaphore, 0), wait(semaphore, 0), wait(semaphore, 0));
        CloseHandle(semaphore);

        SetLastError(5);
        let name: Vec<u16> = "derpos-sync-test\0".encode_utf16().collect();
        let mutex = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        println!("named mutex: {} {}", mutex != 0, GetLastError());
        let again = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        println!("same name: {} {}", again != 0, GetLastError());
        println!("recursive: {} {}", wait(mutex, 0), wait(again, 0));
        println!("release: {} {} {}", ReleaseMutex(mutex), ReleaseMutex(mutex), ReleaseMutex(mutex));
        let thread = start(keeper, mutex as usize, 0);
        wait(thread, INFINITE);
        println!("abandoned: {}", wait(mutex, 0));
        ReleaseMutex(mutex);
        for handle in [thread, again, mutex] {
            CloseHandle(handle);
        }
    }
}

fn thread_control() {
    unsafe {
        DONE.store(0, SeqCst);
        let thread = start(marker, 99, CREATE_SUSPENDED);
        Sleep(50);
        println!("suspended: {} {} {}", DONE.load(SeqCst), exit_code(thread), wait(thread, 0));
        println!("resume: {}", ResumeThread(thread));
        println!("ran: {} {} {}", wait(thread, INFINITE), DONE.load(SeqCst), exit_code(thread));
        println!("resume an ended thread: {}", ResumeThread(thread));

        let mut copy = 0;
        let process = GetCurrentProcess();
        let ok = DuplicateHandle(process, thread, process, &mut copy, 0, 0, 2);
        CloseHandle(thread);
        println!("duplicate: {ok} {}", wait(copy, 0));
        CloseHandle(copy);
        // the handle of the running thread, made usable for others
        let ok = DuplicateHandle(process, GetCurrentThread(), process, &mut copy, 0, 0, 2);
        println!("myself: {ok} {} {}", wait(copy, 0), exit_code(copy));
        println!("priority: {} {}", SetThreadPriority(GetCurrentThread(), 2), GetThreadPriority(GetCurrentThread()));
        CloseHandle(copy);
    }
}

extern "system" fn after_main(main: usize) -> u32 {
    let waited = wait(main as Handle, INFINITE);
    println!("main thread: {waited} {}", exit_code(main as Handle));
    std::process::exit(0)
}

fn other_handles() {
    use std::io::Write;
    use std::os::windows::io::AsRawHandle;
    unsafe {
        let mut file = std::fs::File::create("sync.tmp").unwrap();
        file.write_all(b"ab").unwrap();
        let mut copy = file.try_clone().unwrap();
        file.write_all(b"cd").unwrap();
        drop(file);
        copy.flush().unwrap();
        drop(copy);
        println!("duplicated file: {}", std::fs::read_to_string("sync.tmp").unwrap());

        let process = GetCurrentProcess();
        let mut output = 0;
        let ok = DuplicateHandle(process, GetStdHandle(-11i32 as u32), process, &mut output, 0, 0, 2);
        println!("duplicated output: {ok}");

        let event = CreateEventW(std::ptr::null(), 1, 1, std::ptr::null());
        let file = std::fs::File::open("sync.tmp").unwrap();
        let both = [event, file.as_raw_handle() as Handle];
        println!("event before file: {}", WaitForMultipleObjects(2, both.as_ptr(), 0, 0));
        SetLastError(0);
        println!("nothing: {} {}", wait(0, 0), GetLastError());
        let twice = [event, event];
        println!("twice: {} {}", WaitForMultipleObjects(2, twice.as_ptr(), 1, 0), GetLastError());
        drop(file);
        CloseHandle(event);
    }
    std::fs::remove_file("sync.tmp").unwrap();
}

/// The first thread ends on its own: who waits for it goes on.
fn leave_main_thread() -> ! {
    unsafe {
        let process = GetCurrentProcess();
        let mut main = 0;
        DuplicateHandle(process, GetCurrentThread(), process, &mut main, 0, 0, 2);
        start(after_main, main as usize, 0);
        ExitThread(3)
    }
}

/// A thread function that is no address ends the program, nothing more.
pub fn bad_thread() {
    unsafe {
        let nowhere: extern "system" fn(usize) -> u32 = std::mem::transmute(0x8000_0000_0000usize);
        println!("starting a thread nowhere");
        wait(start(nowhere, 0, 0), 2000);
        println!("still here");
    }
}

/// Needs 40 KiB of stack at once.
extern "system" fn deep(value: usize) -> u32 {
    let mut local = [value as u8; 40 * 1024];
    std::hint::black_box(&mut local);
    u32::from(local[local.len() - 1])
}

/// A small stack size is what is committed, or what is reserved: the thread has all of it in both cases.
fn small_stacks() {
    for flags in [0, 0x1_0000] {
        let mut id = 0;
        let thread = unsafe { CreateThread(std::ptr::null(), 0x1_0000, deep, 9, flags, &mut id) };
        println!("small stack: {} {}", wait(thread, 5000), exit_code(thread));
        unsafe { CloseHandle(thread) };
    }
}

pub fn run() {
    events();
    semaphores_and_mutexes();
    thread_control();
    other_handles();
    small_stacks();
    println!("sync: done");
    leave_main_thread();
}
