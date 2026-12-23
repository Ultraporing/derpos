//! `hello-winstd crt`: functions of the C runtimes, the universal one (`ucrtbase.dll` behind the API sets) and the
//! old `msvcrt.dll`. DerpOS takes them from the installed Windows.

use std::ffi::{CStr, c_char, c_int, c_void};

unsafe extern "C" {
    fn strncmp(a: *const c_char, b: *const c_char, n: usize) -> c_int;
    fn _stricmp(a: *const c_char, b: *const c_char) -> c_int;
    fn strstr(a: *const c_char, b: *const c_char) -> *const c_char;
    fn malloc(size: usize) -> *mut c_void;
    fn realloc(block: *mut c_void, size: usize) -> *mut c_void;
    fn free(block: *mut c_void);
    fn atoi(text: *const c_char) -> c_int;
    fn qsort(base: *mut c_void, count: usize, size: usize, compare: extern "C" fn(*const i32, *const i32) -> c_int);
}

mod old {
    use std::ffi::{c_char, c_int, c_void};

    #[link(name = "msvcrt", kind = "raw-dylib")]
    unsafe extern "C" {
        pub fn strncpy(to: *mut c_char, from: *const c_char, n: usize) -> *mut c_char;
        pub fn wcslen(text: *const u16) -> usize;
        pub fn calloc(count: usize, size: usize) -> *mut c_void;
        pub fn sprintf(to: *mut c_char, format: *const c_char, ...) -> c_int;
        pub fn printf(format: *const c_char, ...) -> c_int;
        pub fn fflush(stream: *mut c_void) -> c_int;
    }
}

extern "C" fn compare(a: *const i32, b: *const i32) -> c_int {
    unsafe { *a - *b }
}

fn text(pointer: *const c_char) -> String {
    unsafe { CStr::from_ptr(pointer) }.to_string_lossy().into_owned()
}

pub fn run() {
    unsafe {
        let (a, b) = (c"hello world".as_ptr(), c"hello there".as_ptr());
        println!("strncmp: {} {}", strncmp(a, b, 6), strncmp(a, b, 7).signum());
        println!("stricmp: {}", _stricmp(c"DerpOS".as_ptr(), c"derpos".as_ptr()));
        println!("strstr: {}", text(strstr(a, c"o w".as_ptr())));
        println!("atoi: {}", atoi(c"  -1234x".as_ptr()));
        let block = malloc(16).cast::<u8>();
        *block = 7;
        let block = realloc(block.cast(), 100_000).cast::<u8>();
        println!("realloc keeps: {}", *block);
        free(block.cast());
        let mut numbers = [5i32, -2, 9, 0];
        qsort(numbers.as_mut_ptr().cast(), numbers.len(), 4, compare);
        println!("qsort: {numbers:?}");

        let mut line = [0i8; 64];
        old::strncpy(line.as_mut_ptr(), c"copied text".as_ptr(), 6);
        println!("msvcrt strncpy: {}", text(line.as_ptr()));
        let wide: Vec<u16> = "wide\0".encode_utf16().collect();
        let zeros = old::calloc(4, 4).cast::<u32>();
        println!("msvcrt wcslen: {}, calloc: {}", old::wcslen(wide.as_ptr()), *zeros.add(3));
        let n = old::sprintf(line.as_mut_ptr(), c"%d %s %05.1f".as_ptr(), 42, c"and".as_ptr(), 2.5f64);
        println!("msvcrt sprintf: {n} {}", text(line.as_ptr()));
        old::printf(c"msvcrt printf: %x\n".as_ptr(), 255u32);
        old::fflush(std::ptr::null_mut());
    }
    println!("crt: done");
}

/// `hello-winstd crtsys`: a runtime DLL that lies only in `\Windows\System32` of the program's volume (the test puts
/// its own DLL there under a runtime's name), and `RtlPcToFileHeader`, which `msvcrt.dll` needs when it starts.
pub fn system() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryA(name: *const u8) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> Option<unsafe extern "C" fn() -> u32>;
        fn RtlPcToFileHeader(pc: *const c_void, base: *mut *mut c_void) -> *mut c_void;
    }
    unsafe {
        let module = LoadLibraryA(c"msvcr120.dll".as_ptr().cast());
        let Some(bump) = GetProcAddress(module, c"tls_bump".as_ptr().cast()) else {
            return println!("crtsys: not loaded");
        };
        println!("from System32: {}", bump());
        let mut base = std::ptr::null_mut();
        let found = RtlPcToFileHeader(bump as *const c_void, &mut base);
        println!("module of a function: {} {}", found == module, base == module);
        let own = RtlPcToFileHeader(run as *const c_void, &mut base);
        println!("own module: {}", !own.is_null() && own != module);
        let none = RtlPcToFileHeader(std::ptr::null(), &mut base);
        println!("no module: {} {}", none.is_null(), base.is_null());
    }
}
