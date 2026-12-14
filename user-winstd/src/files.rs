//! `hello-winstd files DIR`: folders, listings, attributes and file operations. The output is the same on Windows and
//! on DerpOS; DIR must not exist and is removed again.

use std::ffi::{CStr, c_char, c_void};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};

#[repr(C)]
struct FindDataA {
    attributes: u32,
    times: [u32; 6],
    size_high: u32,
    size_low: u32,
    reserved: [u32; 2],
    name: [c_char; 260],
    short: [c_char; 14],
}

unsafe extern "system" {
    fn FindFirstFileA(pattern: *const u8, data: *mut FindDataA) -> isize;
    fn FindNextFileA(handle: isize, data: *mut FindDataA) -> i32;
    fn FindClose(handle: isize) -> i32;
    fn GetFileAttributesA(path: *const u8) -> u32;
    fn GetLastError() -> u32;
    fn CreateFileW(n: *const u16, a: u32, s: u32, p: *const c_void, d: u32, f: u32, t: isize) -> isize;
    fn GetFileSizeEx(handle: isize, size: *mut i64) -> i32;
    fn SetFilePointerEx(handle: isize, distance: i64, new: *mut i64, from: u32) -> i32;
    fn SetEndOfFile(handle: isize) -> i32;
    fn FlushFileBuffers(handle: isize) -> i32;
    fn CloseHandle(handle: isize) -> i32;
    fn CopyFileW(from: *const u16, to: *const u16, fail_if_exists: i32) -> i32;
    fn GetDriveTypeW(root: *const u16) -> u32;
    fn GetLogicalDrives() -> u32;
    fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    fn DeleteFileW(path: *const u16) -> i32;
    fn SetFileInformationByHandle(handle: isize, class: u32, info: *const c_void, size: u32) -> i32;
    fn GetTempPathW(size: u32, buffer: *mut u16) -> u32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// The names `FindFirstFileA` lists for a pattern, sorted, or the error code.
fn find(pattern: &str) -> Result<Vec<String>, u32> {
    let pattern = format!("{pattern}\0");
    unsafe {
        let mut data: FindDataA = std::mem::zeroed();
        let handle = FindFirstFileA(pattern.as_ptr(), &mut data);
        if handle == -1 {
            return Err(GetLastError());
        }
        let mut names = Vec::new();
        loop {
            names.push(CStr::from_ptr(data.name.as_ptr()).to_string_lossy().into_owned());
            if FindNextFileA(handle, &mut data) == 0 {
                break;
            }
        }
        FindClose(handle);
        names.sort();
        Ok(names)
    }
}

fn listing(dir: &str) -> std::io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = entry.metadata()?;
        names.push(if meta.is_dir() { format!("{name}/") } else { format!("{name}:{}", meta.len()) });
    }
    names.sort();
    Ok(names)
}

fn code(result: std::io::Result<()>) -> i32 {
    result.err().and_then(|e| e.raw_os_error()).unwrap_or(0)
}

/// Cases where a careless implementation loses data or claims a success that did not happen.
fn edges(dir: &str) -> std::io::Result<()> {
    let at = |name: &str| format!("{dir}\\{name}");
    let has = |name: &str| fs::read_to_string(at(name)).unwrap_or_else(|_| String::from("-"));
    fs::create_dir(dir)?;
    fs::write(at("a.txt"), "12345")?;
    let mut file = fs::OpenOptions::new().read(true).write(true).open(at("a.txt"))?;
    file.seek(SeekFrom::Start(100))?;
    let mut rest = Vec::new();
    println!("past end: {}", file.read_to_end(&mut rest)?);
    file.seek(SeekFrom::Start(0))?;
    file.read_to_end(&mut rest)?;
    file.set_len(2)?;
    rest.clear();
    println!("after cutting: {}", file.read_to_end(&mut rest)?);
    drop(file);
    fs::write(at("a.txt"), "12345")?;
    unsafe {
        let (a, alias) = (wide(&at("a.txt")), wide(&at(".\\A.TXT")));
        println!("copy onto itself: {} {} {}", CopyFileW(a.as_ptr(), alias.as_ptr(), 0), GetLastError(), has("a.txt"));
        // MOVEFILE_REPLACE_EXISTING
        let moved = MoveFileExW(wide(&at(".\\a.txt")).as_ptr(), a.as_ptr(), 1);
        println!("move onto itself: {moved} {}", has("a.txt"));
        println!("new name in capitals: {} {:?}", MoveFileExW(a.as_ptr(), alias.as_ptr(), 0), find(&at("a.*")));
        fs::write(at("b.txt"), "old")?;
        let b = wide(&at("b.txt"));
        println!("move onto a file: {} {}", MoveFileExW(a.as_ptr(), b.as_ptr(), 0), GetLastError());
        println!("replace it: {} {} {}", MoveFileExW(a.as_ptr(), b.as_ptr(), 1), has("a.txt"), has("b.txt"));
        println!("replace with nothing: {} {}", MoveFileExW(a.as_ptr(), b.as_ptr(), 1), has("b.txt"));
        // GENERIC_READ | GENERIC_WRITE, no sharing, OPEN_EXISTING
        let handle = CreateFileW(b.as_ptr(), 0xC000_0000, 0, std::ptr::null(), 3, 0x80, 0);
        println!("delete while open: {} {}", DeleteFileW(b.as_ptr()), GetLastError());
        let ok = SetFileInformationByHandle(handle, 6, std::ptr::null(), 8);
        let mut size = 0i64;
        GetFileSizeEx(handle, &mut size);
        println!("no information: {ok} {size}");
        SetFilePointerEx(handle, 2 << 20, std::ptr::null_mut(), 0);
        let grown = SetEndOfFile(handle);
        GetFileSizeEx(handle, &mut size);
        println!("grow: {grown} {size}");
        CloseHandle(handle);
        use std::io::Write;
        let mut big = fs::OpenOptions::new().write(true).open(at("b.txt"))?;
        big.seek(SeekFrom::Start(1_500_000))?;
        big.write_all(b"mark")?;
        drop(big);
        let copied = CopyFileW(b.as_ptr(), wide(&at("d.txt")).as_ptr(), 1);
        println!("big copy: {copied} {}", fs::read(at("b.txt"))? == fs::read(at("d.txt"))?);
        let c = wide(&at("c.txt"));
        // CREATE_NEW
        let handle = CreateFileW(c.as_ptr(), 0x4000_0000, 0, std::ptr::null(), 1, 0x80, 0);
        let path = format!("{}\0", at("c.txt"));
        println!("there at once: {}", GetFileAttributesA(path.as_ptr()) != u32::MAX);
        CloseHandle(handle);
        let mut temp = [0u16; 300];
        let length = GetTempPathW(300, temp.as_mut_ptr()) as usize;
        println!("temp path: {}", length > 1 && temp[length - 1] == u16::from(b'\\') && temp[length] == 0);
    }
    for name in ["b.txt", "c.txt", "d.txt"] {
        fs::remove_file(at(name))?;
    }
    fs::remove_dir(dir)?;
    println!("edges: done");
    Ok(())
}

pub fn run(dir: &str) -> std::io::Result<()> {
    let at = |name: &str| format!("{dir}\\{name}");
    fs::create_dir(dir)?;
    println!("again: {}", code(fs::create_dir(dir)));
    fs::write(at("one.txt"), "hello")?;
    fs::write(at("two.log"), "0123456789")?;
    fs::create_dir(at("sub"))?;
    println!("list: {:?}", listing(dir)?);
    println!("find *.txt: {:?}", find(&at("*.txt")));
    println!("find ?wo.*: {:?}", find(&at("?wo.*")));
    println!("find none: {:?}", find(&at("*.none")));
    println!("kinds: {} {}", fs::metadata(dir)?.is_dir(), fs::metadata(at("one.txt"))?.is_dir());
    let missing = format!("{}\0", at("gone"));
    let attributes = unsafe { GetFileAttributesA(missing.as_ptr()) };
    println!("missing: {:x} {}", attributes, unsafe { GetLastError() });
    let mut file = fs::OpenOptions::new().read(true).write(true).open(at("two.log"))?;
    file.seek(SeekFrom::Start(4))?;
    let mut rest = String::new();
    file.read_to_string(&mut rest)?;
    file.set_len(6)?;
    file.seek(SeekFrom::End(0))?;
    file.write_all(b"ab")?;
    drop(file);
    println!("edit: {rest} {}", fs::read_to_string(at("two.log"))?);
    unsafe {
        let path = wide(&at("one.txt"));
        // GENERIC_READ | GENERIC_WRITE, OPEN_EXISTING
        let handle = CreateFileW(path.as_ptr(), 0xC000_0000, 0, std::ptr::null(), 3, 0x80, 0);
        let (mut size, mut place) = (0i64, 0i64);
        let sized = GetFileSizeEx(handle, &mut size);
        SetFilePointerEx(handle, -2, &mut place, 2);
        let cut = SetEndOfFile(handle);
        let flushed = FlushFileBuffers(handle);
        CloseHandle(handle);
        println!("handle: {sized} {size} {place} {cut} {flushed} {}", fs::read_to_string(at("one.txt"))?);
        let (from, to) = (wide(&at("one.txt")), wide(&at("copy.txt")));
        let first = CopyFileW(from.as_ptr(), to.as_ptr(), 1);
        let second = CopyFileW(from.as_ptr(), to.as_ptr(), 1);
        println!("copy: {first} {second} {}", GetLastError());
        let root = wide("C:\\");
        println!("drive: {} {}", GetDriveTypeW(root.as_ptr()), GetLogicalDrives() >> 2 & 1);
    }
    fs::rename(at("two.log"), at("moved.log"))?;
    println!("list: {:?}", listing(dir)?);
    println!("delete a folder: {}", code(fs::remove_file(at("sub"))) != 0);
    println!("remove a file as folder: {}", code(fs::remove_dir(at("copy.txt"))) != 0);
    println!("remove a full folder: {}", code(fs::remove_dir(dir)));
    for name in ["one.txt", "copy.txt", "moved.log"] {
        fs::remove_file(at(name))?;
    }
    fs::remove_dir(at("sub"))?;
    fs::remove_dir(dir)?;
    println!("temp: {}", !std::env::temp_dir().as_os_str().is_empty());
    println!("files: done, {}", fs::metadata(dir).is_err());
    edges(dir)?;
    Ok(())
}
