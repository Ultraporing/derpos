//! `hello-winstd mapping`: file mappings and FormatMessage. The output is the same on Windows and on DerpOS. It works
//! on the file MAPTEST.BIN in the current folder.

use std::ffi::c_void;

const PAGE_READONLY: u32 = 0x02;
const PAGE_READWRITE: u32 = 0x04;
const FILE_MAP_COPY: u32 = 1;
const FILE_MAP_WRITE: u32 = 2;
const FILE_MAP_READ: u32 = 4;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;
const INVALID: usize = usize::MAX;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateFileMappingA(
        file: usize,
        security: *const c_void,
        protect: u32,
        high: u32,
        low: u32,
        name: *const u8,
    ) -> usize;
    fn CreateFileMappingW(
        file: usize,
        security: *const c_void,
        protect: u32,
        high: u32,
        low: u32,
        name: *const u16,
    ) -> usize;
    fn OpenFileMappingA(access: u32, inherit: i32, name: *const u8) -> usize;
    fn MapViewOfFile(mapping: usize, access: u32, high: u32, low: u32, bytes: usize) -> *mut u8;
    fn UnmapViewOfFile(address: *const u8) -> i32;
    fn FlushViewOfFile(address: *const u8, bytes: usize) -> i32;
    fn CloseHandle(handle: usize) -> i32;
    fn VirtualQuery(address: *const u8, info: *mut u8, length: usize) -> usize;
    fn GetLastError() -> u32;
    fn SetLastError(code: u32);
    fn CreateFileA(
        name: *const u8,
        access: u32,
        share: u32,
        security: *const c_void,
        disposition: u32,
        flags: u32,
        template: usize,
    ) -> usize;
    fn FormatMessageA(
        flags: u32,
        source: *const c_void,
        id: u32,
        language: u32,
        buffer: *mut u8,
        size: u32,
        args: *const c_void,
    ) -> u32;
}

fn last() -> u32 {
    unsafe { GetLastError() }
}

/// The `PAGE_*` protection of the page at `address` (the Protect field of MEMORY_BASIC_INFORMATION).
fn protection(address: *const u8) -> u32 {
    let mut info = [0u32; 12];
    unsafe { VirtualQuery(address, info.as_mut_ptr().cast(), 48) };
    info[9]
}

fn open(path: &str, access: u32) -> usize {
    let name = format!("{path}\0");
    unsafe { CreateFileA(name.as_ptr(), access, 3, std::ptr::null(), OPEN_EXISTING, 0x80, 0) }
}

pub fn run() {
    let file = "MAPTEST.BIN";
    std::fs::write(file, b"Hello mapping file").unwrap();

    // the page file: shared by name and between threads
    let none = std::ptr::null();
    unsafe { SetLastError(0) };
    let zero = unsafe { CreateFileMappingA(INVALID, none, PAGE_READWRITE, 0, 0, std::ptr::null()) };
    println!("page file, no size: {} {}", zero, last());
    let name = b"derp mapping\0";
    let shared = unsafe { CreateFileMappingA(INVALID, none, PAGE_READWRITE, 0, 65536, name.as_ptr()) };
    println!("page file: {} {}", shared != 0, last());
    let again = unsafe { CreateFileMappingA(INVALID, none, PAGE_READWRITE, 0, 65536, name.as_ptr()) };
    println!("same name: {} {}", again != 0, last());
    let other = unsafe { OpenFileMappingA(FILE_MAP_WRITE, 0, name.as_ptr()) };
    println!("open: {}", other != 0);
    let missing = unsafe { OpenFileMappingA(FILE_MAP_WRITE, 0, b"no such\0".as_ptr()) };
    println!("open missing: {} {}", missing, last());
    let wide: Vec<u16> = "derp mapping\0".encode_utf16().collect();
    let wrong = unsafe { CreateFileMappingW(INVALID, none, PAGE_READWRITE, 0, 100, wide.as_ptr()) };
    println!("wide name: {} {}", wrong != 0, last());
    let view = unsafe { MapViewOfFile(shared, FILE_MAP_WRITE, 0, 0, 0) };
    let second = unsafe { MapViewOfFile(other, FILE_MAP_WRITE, 0, 0, 4096) };
    println!("views: {} {}", !view.is_null(), !second.is_null());
    let (a, b) = (view as usize, second as usize);
    let writer = std::thread::spawn(move || unsafe { (a as *mut u8).add(100).write_volatile(42) });
    writer.join().unwrap();
    println!("fresh: {} thread wrote: {}", unsafe { second.read_volatile() }, unsafe {
        (b as *const u8).add(100).read()
    });
    unsafe { view.add(7).write_volatile(9) };
    println!("seen by other view: {}", unsafe { second.add(7).read_volatile() });
    println!("last page: {}", unsafe { view.add(65535).read_volatile() });
    println!("bad offset: {} {}", unsafe { MapViewOfFile(shared, FILE_MAP_WRITE, 0, 4096, 0) } as usize, last());
    println!("past the end: {} {}", unsafe { MapViewOfFile(shared, FILE_MAP_WRITE, 0, 65536, 0) } as usize, last());
    println!("too long: {} {}", unsafe { MapViewOfFile(shared, FILE_MAP_WRITE, 0, 0, 65537) } as usize, last());
    println!("bad handle: {} {}", unsafe { MapViewOfFile(12345, FILE_MAP_WRITE, 0, 0, 0) } as usize, last());
    println!("unmap: {}", unsafe { UnmapViewOfFile(second) });
    println!("unmap nowhere: {} {}", unsafe { UnmapViewOfFile(0x10000 as *const u8) }, last());
    unsafe { CloseHandle(shared) };
    unsafe { CloseHandle(again) };
    unsafe { CloseHandle(other) };
    unsafe { CloseHandle(wrong) };
    println!("view after close: {}", unsafe { view.add(7).read_volatile() });
    println!("unmap last: {}", unsafe { UnmapViewOfFile(view) });
    println!("name gone: {}", unsafe { OpenFileMappingA(FILE_MAP_WRITE, 0, name.as_ptr()) });

    // a file
    let handle = open(file, GENERIC_READ | GENERIC_WRITE);
    let mapping = unsafe { CreateFileMappingA(handle, none, PAGE_READWRITE, 0, 0, std::ptr::null()) };
    println!("file mapping: {}", mapping != 0);
    let view = unsafe { MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, 0) };
    let text = unsafe { std::slice::from_raw_parts(view, 18) };
    println!("content: {}", String::from_utf8_lossy(text));
    unsafe { view.write_volatile(b'J') };
    println!("flush: {}", unsafe { FlushViewOfFile(view, 0) });
    println!("on disk after flush: {}", String::from_utf8_lossy(&std::fs::read(file).unwrap()));
    let copy = unsafe { MapViewOfFile(mapping, FILE_MAP_COPY, 0, 0, 0) };
    unsafe { copy.add(1).write_volatile(b'E') };
    println!("copy: {} shared: {}", unsafe { copy.add(1).read_volatile() } as char, unsafe {
        view.add(1).read_volatile()
    } as char);
    unsafe { UnmapViewOfFile(copy) };
    unsafe { view.add(2).write_volatile(b'L') };
    unsafe { UnmapViewOfFile(view) };
    unsafe { CloseHandle(mapping) };
    unsafe { CloseHandle(handle) };
    println!("on disk: {}", String::from_utf8_lossy(&std::fs::read(file).unwrap()));

    // read only
    let handle = open(file, GENERIC_READ);
    let mapping = unsafe { CreateFileMappingA(handle, none, PAGE_READONLY, 0, 0, std::ptr::null()) };
    println!("read only mapping: {}", mapping != 0);
    println!("write view: {} {}", unsafe { MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, 0) } as usize, last());
    let view = unsafe { MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 5) };
    println!("read view: {}", String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(view, 5) }));
    unsafe { UnmapViewOfFile(view) };
    unsafe { CloseHandle(mapping) };
    let wrong = unsafe { CreateFileMappingA(handle, none, PAGE_READWRITE, 0, 0, std::ptr::null()) };
    println!("write mapping of a read handle: {} {}", wrong, last());
    let long = unsafe { CreateFileMappingA(handle, none, PAGE_READONLY, 0, 100000, std::ptr::null()) };
    println!("read mapping longer than the file: {} {}", long, last());
    unsafe { CloseHandle(handle) };

    // a mapping longer than the file makes it grow
    let handle = open(file, GENERIC_READ | GENERIC_WRITE);
    let mapping = unsafe { CreateFileMappingA(handle, none, PAGE_READWRITE, 0, 100000, std::ptr::null()) };
    let view = unsafe { MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, 0) };
    unsafe { view.add(99999).write_volatile(1) };
    unsafe { UnmapViewOfFile(view) };
    unsafe { CloseHandle(mapping) };
    unsafe { CloseHandle(handle) };
    let data = std::fs::read(file).unwrap();
    println!("grown: {} {} {} {}", data.len(), data[0] as char, data[18], data[99999]);

    // a view that nobody wrote to does not store anything: newer data in the file stays
    let handle = open(file, GENERIC_READ | GENERIC_WRITE);
    let mapping = unsafe { CreateFileMappingA(handle, none, PAGE_READWRITE, 0, 0, std::ptr::null()) };
    let view = unsafe { MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, 0) };
    unsafe { CloseHandle(handle) };
    {
        use std::io::Write;
        let mut other = std::fs::OpenOptions::new().write(true).open(file).unwrap();
        other.write_all(b"NEW").unwrap();
    }
    unsafe { UnmapViewOfFile(view) };
    unsafe { CloseHandle(mapping) };
    println!("unchanged view: {}", String::from_utf8_lossy(&std::fs::read(file).unwrap()[..3]));

    // a view for reading is read only, one for writing is not
    let pages = unsafe { CreateFileMappingA(INVALID, none, PAGE_READWRITE, 0, 8192, std::ptr::null()) };
    let reader = unsafe { MapViewOfFile(pages, FILE_MAP_READ, 0, 0, 0) };
    let writer = unsafe { MapViewOfFile(pages, FILE_MAP_WRITE, 0, 0, 0) };
    unsafe { writer.add(5000).write_volatile(7) };
    println!("read view protect: {} write view protect: {} seen: {}", protection(reader), protection(writer), unsafe {
        reader.add(5000).read_volatile()
    });
    unsafe { UnmapViewOfFile(reader) };
    unsafe { UnmapViewOfFile(writer) };
    unsafe { CloseHandle(pages) };

    // a file of nothing
    std::fs::remove_file(file).unwrap();
    std::fs::write(file, b"").unwrap();
    let handle = open(file, GENERIC_READ | GENERIC_WRITE);
    let empty = unsafe { CreateFileMappingA(handle, none, PAGE_READWRITE, 0, 0, std::ptr::null()) };
    println!("empty file: {} {}", empty, last());
    unsafe { CloseHandle(handle) };
    std::fs::remove_file(file).unwrap();

    // messages
    for (id, language) in [(87, 0x409), (2, 0x409), (5, 0x409)] {
        let mut text = [0u8; 200];
        let n =
            unsafe { FormatMessageA(0x1200, std::ptr::null(), id, language, text.as_mut_ptr(), 200, std::ptr::null()) };
        println!("message {id}: {n} {:?}", String::from_utf8_lossy(&text[..n as usize]));
    }
    let mut text = [0u8; 200];
    let n = unsafe { FormatMessageA(0x12FF, std::ptr::null(), 87, 0x409, text.as_mut_ptr(), 200, std::ptr::null()) };
    println!("message 87 no break: {n} {:?}", String::from_utf8_lossy(&text[..n as usize]));
    released();
    println!("mapping: done");
}

/// Far more than a program can hold, one after the other: what a mapping, a view or a thread had is given back.
fn released() {
    const SIZE: u32 = 8 << 20;
    let mut mappings = true;
    for round in 0..100 {
        let protect = if round % 2 == 0 { PAGE_READWRITE } else { PAGE_READONLY };
        let handle = unsafe { CreateFileMappingA(INVALID, std::ptr::null(), protect, 0, SIZE, std::ptr::null()) };
        let reading = unsafe { MapViewOfFile(handle, FILE_MAP_READ, 0, 0, 0) };
        let copy = unsafe { MapViewOfFile(handle, FILE_MAP_COPY, 0, 0, 0) };
        mappings &= handle != 0 && !reading.is_null() && (round % 2 != 0 || !copy.is_null());
        unsafe {
            UnmapViewOfFile(reading);
            UnmapViewOfFile(copy);
            CloseHandle(handle);
        }
    }
    let threads = (0..300).all(|i| {
        let thread = std::thread::Builder::new().stack_size(2 << 20).spawn(move || std::hint::black_box(i));
        thread.is_ok_and(|t| t.join().is_ok_and(|v| v == i))
    });
    println!("released: mappings {mappings} threads {threads}");
}
