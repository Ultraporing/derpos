//! `hello-winstd dlls`: where DLLs are looked for, forwarded exports, delay-loaded imports and the names of modules.
//! It needs copies of `testdll.dll` beside the program: `PLUG\plug.dll`, `PLUG\peer.dll`, `PLUG2\late.dll`,
//! `PLUG2\plug.dll`, `PLUG3\more.dll` and `PLUG3\extra.dll`; it must be started in its own folder. The output is the same on Windows and on DerpOS.

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::null_mut;

type Module = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryA(name: *const c_char) -> Module;
    fn LoadLibraryExA(name: *const c_char, file: *mut c_void, flags: u32) -> Module;
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> Module;
    fn GetProcAddress(module: Module, name: *const c_char) -> *mut c_void;
    fn GetModuleHandleA(name: *const c_char) -> Module;
    fn GetModuleFileNameA(module: Module, buffer: *mut u8, size: u32) -> u32;
    fn GetModuleFileNameW(module: Module, buffer: *mut u16, size: u32) -> u32;
    fn SetDllDirectoryW(folder: *const u16) -> i32;
    fn GetDllDirectoryW(size: u32, buffer: *mut u16) -> u32;
    fn SetDefaultDllDirectories(flags: u32) -> i32;
    fn AddDllDirectory(folder: *const u16) -> *mut c_void;
    fn RemoveDllDirectory(cookie: *mut c_void) -> i32;
    fn SetCurrentDirectoryW(folder: *const u16) -> i32;
    fn GetCurrentThreadId() -> u32;
    fn GetLastError() -> u32;
    fn SetLastError(error: u32);
}

/// Loaded by the delay-load helper at the first call (build.rs).
#[link(name = "other", kind = "raw-dylib")]
unsafe extern "system" {
    fn counter() -> i32;
}

/// Imports of the program itself: a forwarded export, which the loader follows, and one with a name of 300 characters.
#[link(name = "testdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn fwd_system() -> u32;
    #[link_name = "long_nnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnn"]
    fn long_name(a: i32, b: i32) -> i32;
}

const ALTERED_PATH: u32 = 0x8;
const DLL_LOAD_DIR: u32 = 0x100;
const APPLICATION_DIR: u32 = 0x200;
const USER_DIRS: u32 = 0x400;
const SYSTEM32: u32 = 0x800;
const DEFAULT_DIRS: u32 = 0x1000;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// "loaded", or the error.
fn outcome(module: Module) -> String {
    if module.is_null() { format!("error {}", unsafe { GetLastError() }) } else { String::from("loaded") }
}

/// The function `name` called with the arguments, or the error.
fn result(module: Module, name: &CStr, a: i32, b: i32) -> String {
    called(unsafe { GetProcAddress(module, name.as_ptr()) }, a, b)
}

/// The function with this number.
fn by_number(module: Module, number: usize, a: i32) -> String {
    called(unsafe { GetProcAddress(module, number as *const c_char) }, a, 0)
}

fn called(address: *mut c_void, a: i32, b: i32) -> String {
    if address.is_null() {
        return format!("error {}", unsafe { GetLastError() });
    }
    let function: extern "system" fn(i32, i32) -> i32 = unsafe { std::mem::transmute(address) };
    format!("{}", function(a, b))
}

/// The file name of a module with the folder it lies in, in lower case.
fn place(module: Module) -> String {
    let mut buffer = [0u16; 512];
    let n = unsafe { GetModuleFileNameW(module, buffer.as_mut_ptr(), 512) } as usize;
    let path = String::from_utf16_lossy(&buffer[..n]).to_lowercase();
    let absolute = path.get(1..3) == Some(":\\");
    let parts: Vec<&str> = path.rsplit('\\').take(2).collect();
    format!("{absolute} {}/{}", parts.get(1).unwrap_or(&"?"), parts[0])
}

pub fn run() {
    unsafe {
        let exe = std::env::current_exe().unwrap();
        let folder = exe.parent().unwrap().to_path_buf();
        println!("program: {} {}", exe.is_absolute(), exe.is_file());
        let inside = |name: &str| folder.join(name).to_string_lossy().into_owned();
        let load = |name: &str, flags| LoadLibraryExW(wide(name).as_ptr(), null_mut(), flags);

        // names of modules: whole, cut, and of no module
        let mut small = [0x55u8; 8];
        SetLastError(0);
        let n = GetModuleFileNameA(null_mut(), small.as_mut_ptr(), 8);
        println!("cut name: {n} {} {}", GetLastError(), small[7]);
        println!("no module: {}", GetModuleFileNameA(0x5_0000 as Module, small.as_mut_ptr(), 8));
        println!("own handle: {}", GetModuleHandleA(null_mut()) == GetModuleHandleA(own_name(&exe).as_ptr()));

        // what is not there
        println!("missing: {}", outcome(LoadLibraryA(c"nothere.dll".as_ptr())));
        SetLastError(0);
        println!("missing handle: {} {}", GetModuleHandleA(c"nothere.dll".as_ptr()).is_null(), GetLastError());
        println!("missing path: {}", outcome(load(&inside("nothere\\plug.dll"), 0)));

        // the import that is loaded at its first call
        println!("before the call: {}", GetModuleHandleA(c"other.dll".as_ptr()).is_null());
        println!("delay-loaded: {} {}", counter(), counter());
        println!("after the call: {}", GetModuleHandleA(c"other.dll".as_ptr()).is_null());

        println!("forwarded import: {}", fwd_system() == GetCurrentThreadId());

        println!("long name: {}", long_name(20, 22));

        // a system module that is only loaded when needed, by name and by number (9 is htons)
        let sockets = LoadLibraryA(c"wsock32.dll".as_ptr());
        println!("system module: {}", outcome(sockets));
        let named = result(sockets, c"htons", 0x1234, 0);
        println!("its functions: {named} {}", named == by_number(sockets, 9, 0x1234));

        // testdll.dll imports from itself
        let testdll = GetModuleHandleA(c"testdll.dll".as_ptr());
        println!("import in a circle: {}", result(testdll, c"own_import", 20, 22));

        // a folder of plug-ins: not searched, then by its path, with the DLL's own folder first
        println!("plug by name: {}", outcome(load("plug.dll", 0)));
        println!("plug relative flags: {}", outcome(load("PLUG\\plug.dll", DLL_LOAD_DIR)));
        println!("plug system only: {}", outcome(load("other2.dll", SYSTEM32)));
        let plug = load(&inside("PLUG\\plug.dll"), ALTERED_PATH);
        println!("plug by path: {} {}", outcome(plug), place(plug));
        println!("plug again by name: {}", load("PLUG", 0) == plug);
        println!("plug handle: {}", GetModuleHandleA(c"plug".as_ptr()) == plug);
        println!("add: {}", result(plug, c"add", 20, 22));
        println!("forwarded to the system: {}", result(plug, c"fwd_system", 0, 0) == GetCurrentThreadId().to_string());
        println!("forwarded nowhere: {}", result(plug, c"fwd_missing", 0, 0));
        println!("forwarded beside it: {}", result(plug, c"fwd_add", 20, 22));
        println!("by number: {} {}", result(plug, c"fwd_number", 0, 0), result(plug, c"fwd_number", 0, 0));
        println!("peer: {}", place(GetModuleHandleA(c"peer.dll".as_ptr())));

        // SetDllDirectory: one more folder, instead of the current one
        println!("set folder: {}", SetDllDirectoryW(wide(&inside("PLUG3")).as_ptr()));
        let mut buffer = [0u16; 300];
        let n = GetDllDirectoryW(300, buffer.as_mut_ptr()) as usize;
        println!("folder: {}", String::from_utf16_lossy(&buffer[..n]) == inside("PLUG3"));
        println!("folder size: {}", GetDllDirectoryW(0, null_mut()) as usize == n + 1);
        let more = load("more.dll", 0);
        println!("in the set folder: {} {}", outcome(more), place(more));
        println!("no folder: {}", SetDllDirectoryW(std::ptr::null()));

        // the current folder
        println!("late by name: {}", outcome(load("late.dll", 0)));
        println!("current folder: {}", SetCurrentDirectoryW(wide(&inside("PLUG2")).as_ptr()));
        println!("late with safe folders: {}", outcome(load("late.dll", DEFAULT_DIRS)));
        SetDllDirectoryW(wide("").as_ptr());
        println!("late without the current folder: {}", outcome(load("late.dll", 0)));
        SetDllDirectoryW(std::ptr::null());
        let late = load("late.dll", 0);
        println!("late in the current folder: {} {}", outcome(late), place(late));
        SetCurrentDirectoryW(wide(&folder.to_string_lossy()).as_ptr());

        // two DLLs of one name in two folders are two modules
        let second = load(&inside("PLUG2\\plug.dll"), 0);
        println!("same name: {} {} {}", outcome(second), second != plug, place(second));
        println!("own data: {} {}", result(second, c"counter", 0, 0), result(plug, c"counter", 0, 0));

        // AddDllDirectory
        println!("relative folder: {} {}", AddDllDirectory(wide("PLUG3").as_ptr()).is_null(), GetLastError());
        let cookie = AddDllDirectory(wide(&inside("PLUG3")).as_ptr());
        println!("added: {}", !cookie.is_null());
        println!("not asked for: {}", outcome(load("extra.dll", 0)));
        println!("application only: {}", outcome(load("extra.dll", APPLICATION_DIR)));
        println!("defaults: {} {}", SetDefaultDllDirectories(0), SetDefaultDllDirectories(DEFAULT_DIRS));
        println!("removed: {}", RemoveDllDirectory(cookie));
        println!("after removing: {}", outcome(load("extra.dll", 0)));
        AddDllDirectory(wide(&inside("PLUG3")).as_ptr());
        let extra = load("extra.dll", USER_DIRS);
        println!("user folders: {} {}", outcome(extra), place(extra));
        let extension = LoadLibraryExA(c"nodot.".as_ptr(), null_mut(), 0);
        println!("no extension: {}", outcome(extension));
    }
    println!("dlls: done");
}

fn own_name(exe: &std::path::Path) -> CString {
    CString::new(exe.file_name().unwrap().to_string_lossy().into_owned()).unwrap()
}

/// `hello-winstd dllpath`: `late.dll` in a folder of `PATH`; `dllloop`: a forwarder that names itself (DerpOS only,
/// Windows runs out of stack).
pub fn path() {
    unsafe {
        let folder = std::env::current_exe().unwrap().parent().unwrap().join("PLUG2");
        println!("not in the path: {}", outcome(LoadLibraryA(c"late.dll".as_ptr())));
        let old = std::env::var("PATH").unwrap_or_default();
        std::env::set_var("PATH", format!("{old};{}", folder.display()));
        let late = LoadLibraryA(c"late.dll".as_ptr());
        println!("in the path: {} {}", outcome(late), place(late));
    }
}

pub fn endless() {
    unsafe {
        SetDllDirectoryW(wide("PLUG").as_ptr());
        let plug = LoadLibraryA(c"PLUG\\plug.dll".as_ptr());
        println!("loop: {} {}", outcome(plug), result(plug, c"fwd_loop", 0, 0));
        println!("still works: {}", result(plug, c"fwd_add", 20, 22));
    }
}

/// `hello-winstd dllbroken`: `zbroken.dll` and `zbrpeer.dll` import from each other and `zbroken.dll` turns out to be
/// broken when `zbrpeer.dll` is loaded already: neither may stay (derptool makes the two files).
pub fn broken() {
    unsafe {
        println!("broken: {}", outcome(LoadLibraryA(c"zbroken.dll".as_ptr())));
        let gone = |name: &CStr| GetModuleHandleA(name.as_ptr()).is_null();
        println!("gone: {} {}", gone(c"zbroken.dll"), gone(c"zbrpeer.dll"));
        println!("other: {} {}", counter(), counter());
        // without its partner it loads anew: its DllMain and its thread local storage work
        let partner = LoadLibraryA(c"zbrpeer.dll".as_ptr());
        let (count, bump) = (result(partner, c"counter", 0, 0), result(partner, c"tls_bump", 0, 0));
        println!("partner alone: {} {count} {bump}", outcome(partner));
    }
}
