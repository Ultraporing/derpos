//! `hello-winstd sysext`: what a larger program asks the system at start-up (#34): folders, names, processors,
//! priorities, interlocked lists, console calls, random numbers, COM start-up. It prints nothing that depends on the
//! machine, so the output is the same on Windows and on DerpOS.

use std::ffi::c_void;

#[repr(C)]
struct VersionInfo {
    size: u32,
    major: u32,
    minor: u32,
    build: u32,
    platform: u32,
    text: [u16; 128],
    sp_major: u16,
    sp_minor: u16,
    suite: u16,
    product: u8,
    reserved: u8,
}

#[repr(C, align(16))]
#[derive(Default)]
struct Entry {
    next: usize,
    value: usize,
}

#[repr(C, align(16))]
#[derive(Default)]
struct Head([u64; 2]);

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    fn GetWindowsDirectoryW(buffer: *mut u16, size: u32) -> u32;
    fn GetSystemDirectoryA(buffer: *mut u8, size: u32) -> u32;
    fn GetComputerNameA(buffer: *mut u8, size: *mut u32) -> i32;
    fn GetComputerNameW(buffer: *mut u16, size: *mut u32) -> i32;
    fn GetStartupInfoA(info: *mut u32);
    fn GetEnvironmentVariableA(name: *const u8, buffer: *mut u8, size: u32) -> u32;
    fn SetEnvironmentVariableA(name: *const u8, value: *const u8) -> i32;
    fn GetLastError() -> u32;
    fn SetLastError(error: u32);
    fn GetCurrentProcess() -> isize;
    fn GetProcessAffinityMask(process: isize, mask: *mut usize, system: *mut usize) -> i32;
    fn GetCurrentProcessorNumber() -> u32;
    fn GetActiveProcessorCount(group: u16) -> u32;
    fn GetActiveProcessorGroupCount() -> u16;
    fn GetProcessId(process: isize) -> u32;
    fn GetCurrentProcessId() -> u32;
    fn IsWow64Process(process: isize, wow: *mut i32) -> i32;
    fn SetPriorityClass(process: isize, class: u32) -> i32;
    fn GetPriorityClass(process: isize) -> u32;
    fn SetThreadExecutionState(state: u32) -> u32;
    fn GetSystemPowerStatus(status: *mut [u8; 12]) -> i32;
    fn GetProcessTimes(process: isize, a: *mut u64, b: *mut u64, c: *mut u64, d: *mut u64) -> i32;
    fn GetDiskFreeSpaceExW(folder: *const u16, available: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    fn GetLogicalDriveStringsW(size: u32, buffer: *mut u16) -> u32;
    fn IsBadReadPtr(address: *const c_void, size: usize) -> i32;
    fn IsBadWritePtr(address: *mut c_void, size: usize) -> i32;
    fn MulDiv(a: i32, b: i32, c: i32) -> i32;
    fn lstrcpyA(to: *mut u8, from: *const u8) -> *mut u8;
    fn lstrcpynA(to: *mut u8, from: *const u8, count: i32) -> *mut u8;
    fn lstrcatA(to: *mut u8, from: *const u8) -> *mut u8;
    fn InitializeSListHead(head: *mut Head);
    fn InterlockedPushEntrySList(head: *mut Head, entry: *mut Entry) -> *mut Entry;
    fn InterlockedPopEntrySList(head: *mut Head) -> *mut Entry;
    fn InterlockedFlushSList(head: *mut Head) -> *mut Entry;
    fn QueryDepthSList(head: *mut Head) -> u16;
    fn GetConsoleScreenBufferInfo(console: isize, info: *mut [u8; 22]) -> i32;
    fn SetConsoleTextAttribute(console: isize, attributes: u16) -> i32;
    fn GetStdHandle(which: u32) -> isize;
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn RtlGetVersion(info: *mut VersionInfo) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn VerifyVersionInfoW(info: *mut VersionInfo, types: u32, mask: u64) -> i32;
    fn VerSetConditionMask(mask: u64, types: u32, condition: u8) -> u64;
}

#[link(name = "bcryptprimitives", kind = "raw-dylib")]
unsafe extern "system" {
    fn ProcessPrng(buffer: *mut u8, length: usize) -> i32;
}

#[link(name = "bcrypt", kind = "raw-dylib")]
unsafe extern "system" {
    fn BCryptGenRandom(algorithm: usize, buffer: *mut u8, length: u32, flags: u32) -> i32;
}

#[link(name = "advapi32", kind = "raw-dylib")]
unsafe extern "system" {
    #[link_name = "SystemFunction036"]
    fn RtlGenRandom(buffer: *mut u8, length: u32) -> u8;
}

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *const c_void, model: u32) -> i32;
    fn CoUninitialize();
    fn CoTaskMemAlloc(size: usize) -> *mut u8;
    fn CoTaskMemFree(block: *mut u8);
    fn CoCreateInstance(
        class: *const [u8; 16],
        outer: usize,
        context: u32,
        id: *const [u8; 16],
        out: *mut usize,
    ) -> i32;
}

fn version_info(major: u32) -> VersionInfo {
    // SAFETY: plain numbers, all zero is valid
    let mut info: VersionInfo = unsafe { std::mem::zeroed() };
    info.size = std::mem::size_of::<VersionInfo>() as u32;
    info.major = major;
    info
}

fn wide_text(buffer: &[u16], length: u32) -> String {
    String::from_utf16_lossy(&buffer[..length as usize])
}

fn narrow_text(buffer: &[u8]) -> String {
    let end = buffer.iter().position(|&b| b == 0).unwrap_or(buffer.len());
    String::from_utf8_lossy(&buffer[..end]).into_owned()
}

pub fn run() {
    unsafe {
        // folders
        let (mut system, mut windows) = ([0u16; 300], [0u16; 300]);
        let (n, m) = (GetSystemDirectoryW(system.as_mut_ptr(), 300), GetWindowsDirectoryW(windows.as_mut_ptr(), 300));
        let (system, windows) = (wide_text(&system, n), wide_text(&windows, m));
        println!(
            "folders: {} {} {}",
            system.to_ascii_lowercase().ends_with("\\system32"),
            system.to_ascii_lowercase().starts_with(&windows.to_ascii_lowercase()),
            n > m
        );
        let mut small = [0u16; 4];
        println!("too small: {}", GetSystemDirectoryW(small.as_mut_ptr(), 4) == n + 1);
        let mut narrow = [0u8; 300];
        println!(
            "narrow: {}",
            GetSystemDirectoryA(narrow.as_mut_ptr(), 300) == n && narrow_text(&narrow).len() == n as usize
        );

        // names: the size in and out counts the NUL for a computer name when too small
        let (mut name, mut size) = ([0u8; 64], 64u32);
        let ok = GetComputerNameA(name.as_mut_ptr(), &mut size);
        println!("computer: {} {}", ok, size as usize == narrow_text(&name).len());
        let (mut wname, mut wsize) = ([0u16; 64], 64u32);
        println!("computer w: {}", GetComputerNameW(wname.as_mut_ptr(), &mut wsize));
        let (mut tiny, mut tiny_size) = ([0u8; 1], 1u32);
        println!(
            "computer small: {} {} {}",
            GetComputerNameA(tiny.as_mut_ptr(), &mut tiny_size),
            GetLastError(),
            tiny_size > 1
        );

        // start-up information: the size of the structure
        let mut info = [0u32; 26];
        GetStartupInfoA(info.as_mut_ptr());
        println!("startup: {}", info[0]);

        // environment variables, narrow
        println!("set: {}", SetEnvironmentVariableA(c"DERP_SYSEXT".as_ptr().cast(), c"value".as_ptr().cast()));
        let mut value = [0u8; 16];
        println!(
            "get: {} {}",
            GetEnvironmentVariableA(c"DERP_SYSEXT".as_ptr().cast(), value.as_mut_ptr(), 16),
            narrow_text(&value)
        );
        println!("get small: {}", GetEnvironmentVariableA(c"DERP_SYSEXT".as_ptr().cast(), value.as_mut_ptr(), 3));
        SetLastError(0);
        println!(
            "get none: {} {}",
            GetEnvironmentVariableA(c"DERP_NOPE".as_ptr().cast(), value.as_mut_ptr(), 16),
            GetLastError()
        );

        // processors
        let (mut process, mut every) = (0usize, 0usize);
        let ok = GetProcessAffinityMask(GetCurrentProcess(), &mut process, &mut every);
        let count = GetActiveProcessorCount(0xFFFF);
        println!(
            "affinity: {} {} {} {}",
            ok,
            process != 0 && process & !every == 0,
            count >= 1 && count <= every.count_ones().max(count),
            GetActiveProcessorGroupCount() >= 1
        );
        println!("processor: {}", GetCurrentProcessorNumber() < 1024);
        println!("process id: {}", GetProcessId(GetCurrentProcess()) == GetCurrentProcessId());
        let mut wow = 7;
        println!("wow64: {} {}", IsWow64Process(GetCurrentProcess(), &mut wow), wow);

        // priority, execution state, power, times, disk
        println!(
            "priority: {} {}",
            SetPriorityClass(GetCurrentProcess(), 0x4000),
            GetPriorityClass(GetCurrentProcess())
        );
        println!(
            "priority back: {} {}",
            SetPriorityClass(GetCurrentProcess(), 0x20),
            GetPriorityClass(GetCurrentProcess())
        );
        println!("execution state: {}", SetThreadExecutionState(0x8000_0000) != 0xFFFF_FFFF);
        let mut power = [0u8; 12];
        println!("power: {}", GetSystemPowerStatus(&mut power));
        let mut times = [0u64; 4];
        println!(
            "times: {} {}",
            GetProcessTimes(GetCurrentProcess(), &mut times[0], &mut times[1], &mut times[2], &mut times[3]),
            times[3] < 3_000_000_000
        );
        let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
        let ok = GetDiskFreeSpaceExW(std::ptr::null(), &mut available, &mut total, &mut free);
        println!("disk: {} {}", ok, available <= total && free <= total && total > 0);
        let mut drives = [0u16; 128];
        let needed = GetLogicalDriveStringsW(0, std::ptr::null_mut());
        let written = GetLogicalDriveStringsW(128, drives.as_mut_ptr());
        println!(
            "drives: {} {} {}",
            needed >= 4,
            written >= 3 && written <= needed,
            drives[1] == b':' as u16 && drives[2] == b'\\' as u16
        );

        // small helpers
        println!(
            "muldiv: {} {} {} {} {} {}",
            MulDiv(10, 3, 4),
            MulDiv(-10, 3, 4),
            MulDiv(10, -3, -4),
            MulDiv(1, 1, 0),
            MulDiv(i32::MAX, 2, 1),
            MulDiv(1, 1, 2)
        );
        let block = [0u8; 8];
        println!(
            "bad pointers: {} {} {} {}",
            IsBadReadPtr(block.as_ptr().cast(), 8),
            IsBadReadPtr(std::ptr::null(), 4),
            IsBadReadPtr(std::ptr::null(), 0),
            IsBadWritePtr(0x10 as *mut c_void, 4)
        );
        let mut text = [0u8; 32];
        lstrcpyA(text.as_mut_ptr(), c"abc".as_ptr().cast());
        lstrcatA(text.as_mut_ptr(), c"def".as_ptr().cast());
        println!("lstr: {}", narrow_text(&text));
        lstrcpynA(text.as_mut_ptr(), c"123456".as_ptr().cast(), 4);
        println!("lstrcpyn: {}", narrow_text(&text));

        // versions
        let mut version = version_info(0);
        println!("rtl version: {} {}", RtlGetVersion(&mut version), version.major >= 6);
        let mut wanted = version_info(6);
        let mask = VerSetConditionMask(0, 2, 3); // major version, greater or equal
        println!("verify 6: {}", VerifyVersionInfoW(&mut wanted, 2, mask));
        wanted.major = 99;
        println!("verify 99: {}", VerifyVersionInfoW(&mut wanted, 2, mask));

        // interlocked lists
        let mut head = Head::default();
        InitializeSListHead(&mut head);
        let mut entries: [Entry; 3] = Default::default();
        for (i, entry) in entries.iter_mut().enumerate() {
            entry.value = i + 1;
        }
        let first = InterlockedPushEntrySList(&mut head, &mut entries[0]);
        InterlockedPushEntrySList(&mut head, &mut entries[1]);
        let third = InterlockedPushEntrySList(&mut head, &mut entries[2]);
        println!(
            "slist push: {} {} {}",
            first.is_null(),
            third == &mut entries[1] as *mut Entry,
            QueryDepthSList(&mut head)
        );
        let popped = InterlockedPopEntrySList(&mut head);
        println!("slist pop: {} {}", (*popped).value, QueryDepthSList(&mut head));
        let flushed = InterlockedFlushSList(&mut head);
        println!(
            "slist flush: {} {} {} {}",
            (*flushed).value,
            (*(flushed.read().next as *mut Entry)).value,
            QueryDepthSList(&mut head),
            InterlockedPopEntrySList(&mut head).is_null()
        );

        // no console: the output is a file or a pipe
        let out = GetStdHandle(0xFFFF_FFF5);
        let mut buffer = [0u8; 22];
        SetLastError(0);
        let screen = GetConsoleScreenBufferInfo(out, &mut buffer);
        let screen_error = GetLastError();
        SetLastError(0);
        let attribute = SetConsoleTextAttribute(out, 7);
        println!("console: {} {} {} {}", screen, screen_error, attribute, GetLastError());

        // random numbers
        let (mut a, mut b) = ([0u8; 32], [0u8; 32]);
        let first = ProcessPrng(a.as_mut_ptr(), 32);
        ProcessPrng(b.as_mut_ptr(), 32);
        println!("prng: {} {} {}", first, a != b, a != [0u8; 32]);
        let mut c = [0u8; 16];
        println!("bcrypt: {} {}", BCryptGenRandom(0, c.as_mut_ptr(), 16, 2), c != [0u8; 16]);
        let mut d = [0u8; 16];
        println!("rtlgenrandom: {} {}", RtlGenRandom(d.as_mut_ptr(), 16), d != [0u8; 16]);

        // COM
        let started = CoInitializeEx(std::ptr::null(), 2);
        println!("com: {}", started >= 0);
        let block = CoTaskMemAlloc(64);
        *block.add(63) = 9;
        println!("com memory: {} {}", !block.is_null(), *block.add(63));
        CoTaskMemFree(block);
        let class = [0x44u8; 16];
        let mut object = 5usize;
        let result = CoCreateInstance(&class, 0, 1, &class, &mut object);
        println!("com class: {:x} {}", result as u32, object);
        CoUninitialize();
    }
    println!("sysext: done");
}
