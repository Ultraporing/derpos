//! `hello-winstd names`: the path behind a handle, `SearchPath`, the volume of a path, named objects opened again,
//! `SleepConditionVariableCS` and the older thread pool (timer queues, registered waits). The output is the same on
//! Windows and on DerpOS.

use std::ffi::c_void;
use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicU32, Ordering};

const FOREVER: u32 = u32::MAX;
/// INVALID_HANDLE_VALUE as the completion event: wait for the callbacks.
const WAIT_FOR_THEM: isize = -1;
const ONCE: u32 = 0x8;

type Callback = extern "system" fn(*mut c_void, u8);

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetLastError() -> u32;
    fn GetFinalPathNameByHandleW(file: isize, buffer: *mut u16, size: u32, flags: u32) -> u32;
    fn GetLongPathNameW(from: *const u16, buffer: *mut u16, size: u32) -> u32;
    fn SearchPathW(
        path: *const u16,
        file: *const u16,
        extension: *const u16,
        size: u32,
        buffer: *mut u16,
        part: *mut *const u16,
    ) -> u32;
    fn GetVolumeInformationW(
        root: *const u16,
        label: *mut u16,
        label_size: u32,
        serial: *mut u32,
        component: *mut u32,
        flags: *mut u32,
        system: *mut u16,
        system_size: u32,
    ) -> i32;
    fn GetVolumePathNameW(file: *const u16, buffer: *mut u16, size: u32) -> i32;
    fn GetLocaleInfoEx(name: *const u16, kind: u32, data: *mut u16, size: i32) -> i32;
    fn CreateEventW(attributes: *const c_void, manual: i32, set: i32, name: *const u16) -> isize;
    fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> isize;
    fn CreateSemaphoreW(attributes: *const c_void, count: i32, maximum: i32, name: *const u16) -> isize;
    fn OpenSemaphoreW(access: u32, inherit: i32, name: *const u16) -> isize;
    fn SetEvent(event: isize) -> i32;
    fn CloseHandle(handle: isize) -> i32;
    fn WaitForSingleObject(handle: isize, milliseconds: u32) -> u32;
    fn InitializeCriticalSection(section: *mut [u64; 5]);
    fn EnterCriticalSection(section: *mut [u64; 5]);
    fn LeaveCriticalSection(section: *mut [u64; 5]);
    fn InitializeConditionVariable(condition: *mut u64);
    fn SleepConditionVariableCS(condition: *mut u64, section: *mut [u64; 5], milliseconds: u32) -> i32;
    fn WakeAllConditionVariable(condition: *mut u64);
    fn CreateTimerQueue() -> isize;
    fn DeleteTimerQueueEx(queue: isize, event: isize) -> i32;
    fn CreateTimerQueueTimer(
        timer: *mut isize,
        queue: isize,
        callback: Callback,
        parameter: *mut c_void,
        due: u32,
        period: u32,
        flags: u32,
    ) -> i32;
    fn DeleteTimerQueueTimer(queue: isize, timer: isize, event: isize) -> i32;
    fn RegisterWaitForSingleObject(
        wait: *mut isize,
        object: isize,
        callback: Callback,
        parameter: *mut c_void,
        milliseconds: u32,
        flags: u32,
    ) -> i32;
    fn UnregisterWaitEx(wait: isize, event: isize) -> i32;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn text(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|&u| u == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

fn paths() {
    let Ok(exe) = std::env::current_exe() else { return println!("names: no program path") };
    let exe = exe.to_string_lossy().into_owned();
    let name = exe.rsplit('\\').next().unwrap_or("").to_ascii_lowercase();
    let mut out = [0u16; 600];
    let file = std::fs::File::open(&exe).expect("the program opens");
    let n = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle() as isize, out.as_mut_ptr(), 600, 0) };
    let found = text(&out);
    println!(
        "final path: {} {} {}",
        n as usize == found.encode_utf16().count(),
        found.starts_with("\\\\?\\"),
        found.to_ascii_lowercase().ends_with(&format!("\\{name}"))
    );
    let small = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle() as isize, out.as_mut_ptr(), 1, 0) };
    println!("final path, small buffer: {}", small == n + 1);
    let n = unsafe { GetLongPathNameW(wide(&exe).as_ptr(), out.as_mut_ptr(), 600) };
    println!("long path: {} {}", n != 0, text(&out).eq_ignore_ascii_case(&exe));
    let n = unsafe { GetLongPathNameW(wide("no such file").as_ptr(), out.as_mut_ptr(), 600) };
    println!("long path of nothing: {n} {}", unsafe { GetLastError() });
    let mut part = std::ptr::null();
    let n = unsafe {
        SearchPathW(std::ptr::null(), wide(&name).as_ptr(), std::ptr::null(), 600, out.as_mut_ptr(), &mut part)
    };
    let offset = (part as usize).wrapping_sub(out.as_ptr() as usize) / 2;
    println!("search: {} {}", n != 0, out.get(offset..).is_some_and(|p| text(p).eq_ignore_ascii_case(&name)));
    let n = unsafe {
        SearchPathW(
            std::ptr::null(),
            wide("nothing-there").as_ptr(),
            wide(".exe").as_ptr(),
            600,
            out.as_mut_ptr(),
            &mut part,
        )
    };
    println!("search of nothing: {n} {}", unsafe { GetLastError() });
    let root = wide(&exe[..3]);
    let (mut serial, mut component, mut flags, mut system) = (0u32, 0u32, 0u32, [0u16; 32]);
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            std::ptr::null_mut(),
            0,
            &mut serial,
            &mut component,
            &mut flags,
            system.as_mut_ptr(),
            32,
        )
    };
    println!("volume: {ok} {component} {} {}", flags & 6, text(&system));
    let ok = unsafe { GetVolumePathNameW(wide(&exe).as_ptr(), out.as_mut_ptr(), 600) };
    println!("volume path: {ok} {}", text(&out).eq_ignore_ascii_case(&exe[..3]));
    let n = unsafe { GetLocaleInfoEx(wide("en-US").as_ptr(), 0xE, out.as_mut_ptr(), 600) };
    println!("locale: {n} {}", text(&out));
}

fn named() {
    unsafe {
        let name = wide("derp names event");
        println!("open before: {} {}", OpenEventW(0x1F0003, 0, name.as_ptr()), GetLastError());
        let event = CreateEventW(std::ptr::null(), 1, 0, name.as_ptr());
        let again = OpenEventW(0x1F0003, 0, name.as_ptr());
        SetEvent(again);
        println!("open event: {} {}", again != 0, WaitForSingleObject(event, 0));
        CloseHandle(again);
        CloseHandle(event);
        println!("open after: {}", OpenEventW(0x1F0003, 0, name.as_ptr()));
        let name = wide("derp names semaphore");
        let semaphore = CreateSemaphoreW(std::ptr::null(), 1, 1, name.as_ptr());
        let again = OpenSemaphoreW(0x1F0003, 0, name.as_ptr());
        println!("open semaphore: {} {}", again != 0, WaitForSingleObject(again, 0));
        CloseHandle(again);
        CloseHandle(semaphore);
    }
}

struct Shared {
    section: [u64; 5],
    condition: u64,
    ready: AtomicU32,
}

fn condition() {
    let shared = Box::leak(Box::new(Shared { section: [0; 5], condition: 1, ready: AtomicU32::new(0) }));
    let address = std::ptr::from_mut(shared) as usize;
    unsafe {
        InitializeCriticalSection(&mut shared.section);
        InitializeConditionVariable(&mut shared.condition);
        EnterCriticalSection(&mut shared.section);
        let ok = SleepConditionVariableCS(&mut shared.condition, &mut shared.section, 20);
        println!("condition timeout: {ok} {}", GetLastError());
    }
    let waker = std::thread::spawn(move || unsafe {
        let shared = address as *mut Shared;
        EnterCriticalSection(&mut (*shared).section);
        (*shared).ready.store(1, Ordering::SeqCst);
        WakeAllConditionVariable(&mut (*shared).condition);
        LeaveCriticalSection(&mut (*shared).section);
    });
    unsafe {
        let mut ok = 1;
        while shared.ready.load(Ordering::SeqCst) == 0 && ok != 0 {
            ok = SleepConditionVariableCS(&mut shared.condition, &mut shared.section, 5000);
        }
        LeaveCriticalSection(&mut shared.section);
        println!("condition woken: {ok}");
    }
    waker.join().expect("the waker ends");
}

static FIRED: AtomicU32 = AtomicU32::new(0);
static TIMED_OUT: AtomicU32 = AtomicU32::new(0);

/// `parameter` is the event to set.
extern "system" fn called(parameter: *mut c_void, timed_out: u8) {
    FIRED.fetch_add(1, Ordering::SeqCst);
    TIMED_OUT.store(u32::from(timed_out), Ordering::SeqCst);
    unsafe { SetEvent(parameter as isize) };
}

fn old_pool() {
    unsafe {
        // auto reset: each callback is seen once
        let done = CreateEventW(std::ptr::null(), 0, 0, std::ptr::null());
        let parameter = done as *mut c_void;
        let mut timer = 0;
        let ok = CreateTimerQueueTimer(&mut timer, 0, called, parameter, 10, 10, 0);
        let waits = [WaitForSingleObject(done, FOREVER), WaitForSingleObject(done, FOREVER)];
        let ended = DeleteTimerQueueTimer(0, timer, WAIT_FOR_THEM);
        println!("timer: {ok} {waits:?} {ended} {}", TIMED_OUT.load(Ordering::SeqCst));
        WaitForSingleObject(done, 0);

        let queue = CreateTimerQueue();
        let ok = CreateTimerQueueTimer(&mut timer, queue, called, parameter, 0, 0, 0);
        let waited = WaitForSingleObject(done, FOREVER);
        let ended = DeleteTimerQueueEx(queue, WAIT_FOR_THEM);
        println!("timer queue: {} {ok} {waited} {ended}", queue != 0);

        let signal = CreateEventW(std::ptr::null(), 0, 0, std::ptr::null());
        let mut wait = 0;
        let ok = RegisterWaitForSingleObject(&mut wait, signal, called, parameter, FOREVER, 0);
        for round in 0..2 {
            SetEvent(signal);
            let waited = WaitForSingleObject(done, FOREVER);
            println!("wait {round}: {ok} {waited} {}", TIMED_OUT.load(Ordering::SeqCst));
        }
        println!("unregister: {}", UnregisterWaitEx(wait, WAIT_FOR_THEM));

        let before = FIRED.load(Ordering::SeqCst);
        let ok = RegisterWaitForSingleObject(&mut wait, signal, called, parameter, 10, ONCE);
        let waited = WaitForSingleObject(done, FOREVER);
        let again = WaitForSingleObject(done, 60);
        println!(
            "wait timeout: {ok} {waited} {again} {} {}",
            TIMED_OUT.load(Ordering::SeqCst),
            FIRED.load(Ordering::SeqCst) - before
        );
        println!("unregister: {}", UnregisterWaitEx(wait, WAIT_FOR_THEM));
        CloseHandle(signal);
        CloseHandle(done);
    }
}

pub fn run() {
    paths();
    named();
    condition();
    old_pool();
}
