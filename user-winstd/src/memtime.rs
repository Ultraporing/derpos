//! `hello-winstd memtime`: memory, time and locale functions. The output is the same on Windows and on DerpOS: it
//! prints nothing that depends on the machine, its clock, time zone or language (the locale asked is the invariant).

use std::ffi::c_void;

#[repr(C)]
#[derive(Default)]
struct MemoryInfo {
    base: usize,
    allocation_base: usize,
    allocation_protect: u32,
    partition: u32,
    region_size: usize,
    state: u32,
    protect: u32,
    kind: u32,
}

#[repr(C)]
#[derive(Default)]
struct MemoryStatus {
    length: u32,
    load: u32,
    total: u64,
    available: u64,
    rest: [u64; 5],
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct SystemTime {
    year: u16,
    month: u16,
    weekday: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[repr(C)]
struct TimeZone {
    bias: i32,
    standard_name: [u16; 32],
    standard_date: SystemTime,
    standard_bias: i32,
    daylight_name: [u16; 32],
    daylight_date: SystemTime,
    daylight_bias: i32,
}

unsafe extern "system" {
    fn VirtualAlloc(address: *const c_void, size: usize, kind: u32, protect: u32) -> usize;
    fn VirtualProtect(address: usize, size: usize, protect: u32, old: *mut u32) -> i32;
    fn VirtualQuery(address: usize, info: *mut MemoryInfo, length: usize) -> usize;
    fn VirtualFree(address: usize, size: usize, kind: u32) -> i32;
    fn GlobalAlloc(flags: u32, size: usize) -> usize;
    fn GlobalLock(memory: usize) -> *mut u8;
    fn GlobalUnlock(memory: usize) -> i32;
    fn GlobalSize(memory: usize) -> usize;
    fn GlobalFree(memory: usize) -> usize;
    fn LocalAlloc(flags: u32, size: usize) -> usize;
    fn LocalFree(memory: usize) -> usize;
    fn GlobalMemoryStatusEx(status: *mut MemoryStatus) -> i32;
    fn FileTimeToSystemTime(file: *const u64, system: *mut SystemTime) -> i32;
    fn SystemTimeToFileTime(system: *const SystemTime, file: *mut u64) -> i32;
    fn FileTimeToLocalFileTime(file: *const u64, local: *mut u64) -> i32;
    fn LocalFileTimeToFileTime(local: *const u64, file: *mut u64) -> i32;
    fn CompareFileTime(a: *const u64, b: *const u64) -> i32;
    fn GetSystemTime(time: *mut SystemTime);
    fn GetLocalTime(time: *mut SystemTime);
    fn GetTimeZoneInformation(zone: *mut TimeZone) -> u32;
    fn GetTickCount64() -> u64;
    fn Sleep(milliseconds: u32);
    fn CompareStringW(locale: u32, flags: u32, a: *const u16, na: i32, b: *const u16, nb: i32) -> i32;
    fn LCMapStringW(locale: u32, flags: u32, from: *const u16, n: i32, to: *mut u16, capacity: i32) -> i32;
    fn GetLocaleInfoW(locale: u32, kind: u32, data: *mut u16, capacity: i32) -> i32;
    fn GetLocaleInfoA(locale: u32, kind: u32, data: *mut u8, capacity: i32) -> i32;
    fn GetStringTypeW(kind: u32, text: *const u16, n: i32, types: *mut u16) -> i32;
    fn GetLastError() -> u32;
    fn SetLastError(error: u32);
}

const INVARIANT: u32 = 0x7F;

fn query(address: usize) -> MemoryInfo {
    let mut info = MemoryInfo::default();
    unsafe { VirtualQuery(address, &mut info, size_of::<MemoryInfo>()) };
    info
}

fn memory() {
    unsafe {
        // MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
        let p = VirtualAlloc(std::ptr::null(), 0x3000, 0x3000, 4);
        let show = |what: &str, address: usize| {
            let i = query(address);
            let (base, allocation) = (i.base - p, i.allocation_base - p);
            println!("{what}: {base:x} {allocation:x} {:x} {:x} {} {:x}", i.region_size, i.state, i.protect, i.kind);
        };
        show("new", p);
        show("inside", p + 0x1234);
        let mut old = 0;
        let ok = VirtualProtect(p + 0x1000, 0x1000, 2, &mut old);
        println!("read only: {ok} {old}");
        show("first", p);
        show("second", p + 0x1000);
        show("third", p + 0x2000);
        let ok = VirtualProtect(p + 0x1000, 0x1000, 4, &mut old);
        println!("back: {ok} {old}");
        show("whole again", p);
        SetLastError(0);
        let ok = VirtualProtect(0x10000, 0x1000, 4, &mut old);
        println!("nowhere: {ok} {}", GetLastError());
        println!("free: {:x}", query(0x10000).state);
        let code = query(memory as *const () as usize);
        println!("code: {:x} {:x} {}", code.state, code.kind, matches!(code.protect, 0x20 | 0x40));
        println!("release: {}", VirtualFree(p, 0, 0x8000));

        // GMEM_MOVEABLE | GMEM_ZEROINIT
        let global = GlobalAlloc(0x42, 100);
        let at = GlobalLock(global);
        println!("global: {} {} {}", !at.is_null(), GlobalSize(global) >= 100, *at.add(99));
        at.write(7);
        GlobalUnlock(global);
        let kept = *GlobalLock(global);
        println!("global kept: {kept} {}", GlobalFree(global));
        let local = LocalAlloc(0x40, 10);
        let zero = *(local as *const u8).add(9);
        println!("local: {zero} {}", LocalFree(local));
        let mut status = MemoryStatus { length: 64, ..Default::default() };
        let ok = GlobalMemoryStatusEx(&mut status);
        let sane = status.total >= status.available && status.available > 0 && status.load <= 100;
        println!("status: {ok} {sane}");
    }
}

fn time() {
    unsafe {
        let stamp = 132_514_164_951_234_567u64; // 2020
        let mut t = SystemTime::default();
        let ok = FileTimeToSystemTime(&stamp, &mut t);
        println!(
            "to system time: {ok} {}-{}-{} {}:{}:{}.{} day {}",
            t.year, t.month, t.day, t.hour, t.minute, t.second, t.milliseconds, t.weekday
        );
        let mut back = 0u64;
        t.weekday = 0; // not read
        println!("to file time: {} {back}", SystemTimeToFileTime(&t, &mut back));
        println!("after: {back}");
        SetLastError(0);
        let bad = u64::MAX;
        println!("bad file time: {} {}", FileTimeToSystemTime(&bad, &mut t), GetLastError());
        let wrong = SystemTime { year: 2021, month: 2, day: 29, ..Default::default() };
        SetLastError(0);
        println!("no such day: {} {}", SystemTimeToFileTime(&wrong, &mut back), GetLastError());
        let (mut local, mut again) = (0u64, 0u64);
        FileTimeToLocalFileTime(&stamp, &mut local);
        LocalFileTimeToFileTime(&local, &mut again);
        println!("local and back: {}", again == stamp);
        let later = stamp + 1;
        println!(
            "compare: {} {} {}",
            CompareFileTime(&stamp, &later),
            CompareFileTime(&stamp, &stamp),
            CompareFileTime(&later, &stamp)
        );
        let (mut utc, mut here) = (SystemTime::default(), SystemTime::default());
        GetSystemTime(&mut utc);
        GetLocalTime(&mut here);
        let mut zone: TimeZone = std::mem::zeroed();
        let id = GetTimeZoneInformation(&mut zone);
        let summer = if id == 2 { zone.daylight_bias } else { zone.standard_bias };
        let minutes = |t: &SystemTime| i32::from(t.hour) * 60 + i32::from(t.minute);
        let apart = (minutes(&utc) - minutes(&here) - zone.bias - summer).rem_euclid(24 * 60);
        println!("now: {} {} {}", utc.year >= 2024, id <= 2, apart <= 1 || apart >= 24 * 60 - 1);
        let before = GetTickCount64();
        Sleep(30);
        println!("ticks: {}", GetTickCount64() - before >= 20);
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn locale() {
    unsafe {
        // NORM_IGNORECASE is 1; 1 less, 2 equal, 3 greater
        let compare =
            |a: &str, b: &str, flags| CompareStringW(INVARIANT, flags, wide(a).as_ptr(), -1, wide(b).as_ptr(), -1);
        println!("compare: {} {} {}", compare("abc", "ABC", 1), compare("a", "b", 0), compare("b", "a", 0));
        println!("linguistic: {} {} {}", compare("a", "B", 0), compare("a", "A", 0), compare("ab", "abc", 0));
        let part = CompareStringW(INVARIANT, 0, wide("abX").as_ptr(), 2, wide("abY").as_ptr(), 2);
        println!("counted: {part}");
        for (what, flags) in [("upper", 0x200), ("lower", 0x100)] {
            let text = wide("Hallo ä 1");
            let needed = LCMapStringW(INVARIANT, flags, text.as_ptr(), -1, std::ptr::null_mut(), 0);
            let mut out = [0u16; 32];
            let n = LCMapStringW(INVARIANT, flags, text.as_ptr(), -1, out.as_mut_ptr(), 32);
            println!("{what}: {needed} {n} {}", String::from_utf16_lossy(&out[..n.max(1) as usize - 1]));
        }
        // decimal and thousands separator, language, ANSI code page, short date
        for kind in [0x0E, 0x0F, 0x59, 0x1004, 0x1F] {
            let mut data = [0u16; 64];
            let n = GetLocaleInfoW(INVARIANT, kind, data.as_mut_ptr(), 64);
            println!("locale {kind:x}: {n} {}", String::from_utf16_lossy(&data[..n.max(1) as usize - 1]));
        }
        let mut page = 0u32;
        let n = GetLocaleInfoW(INVARIANT, 0x2000_1004, (&mut page as *mut u32).cast(), 2);
        println!("as number: {n} {page}");
        let mut narrow = [0u8; 8];
        let n = GetLocaleInfoA(INVARIANT, 0x0E, narrow.as_mut_ptr(), 8);
        println!("narrow: {n} {}", narrow[0] as char);
        SetLastError(0);
        println!("unknown: {} {}", GetLocaleInfoW(INVARIANT, 0x7777, std::ptr::null_mut(), 0), GetLastError());
        let text = wide("Aa1 .\n");
        let mut types = [0u16; 6];
        let ok = GetStringTypeW(1, text.as_ptr(), 6, types.as_mut_ptr());
        println!("types: {ok} {types:x?}");
    }
}

/// What allocators of real programs rely on.
fn allocator() {
    unsafe {
        let take = |size: usize| VirtualAlloc(std::ptr::null(), size, 0x3000, 4);
        let (a, b) = (take(0x1000), take(0x10000));
        println!("aligned: {} {}", a % 0x10000, b % 0x10000);
        VirtualFree(a, 0, 0x8000);
        VirtualFree(b, 0, 0x8000);
        // a buffer taken and given back again and again, more in all than a program may have at once
        let mut fine = true;
        for round in 0..700 {
            let p = take(1 << 20) as *mut u8;
            fine = !p.is_null() && *p == 0 && *p.add((1 << 20) - 1) == 0;
            if !fine {
                println!("churn stopped at {round}");
                break;
            }
            p.write(1);
            p.add((1 << 20) - 1).write(1);
            VirtualFree(p as usize, 0, 0x8000);
        }
        println!("churn: {fine}");
        let too_big = take(1 << 45);
        println!("too big: {too_big} {}", take(1 << 20) != 0);
        println!("huge global: {} {}", GlobalAlloc(0, usize::MAX), GlobalAlloc(0, usize::MAX - 32));
        let mut zone: TimeZone = std::mem::zeroed();
        GetTimeZoneInformation(&mut zone);
        let dated = zone.daylight_date.month != 0 && zone.standard_date.month != 0;
        println!("dates: {}", (zone.daylight_bias != 0) == dated);
    }
}

pub fn run() {
    memory();
    time();
    locale();
    allocator();
    println!("memtime: done");
}
