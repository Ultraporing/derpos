//! `xlibc.elf exec shell`: what a Linux program expects of `/bin/sh`, through the C library's `system` and `popen`.
//! Every line says `true` on Linux too.

use super::*;

unsafe extern "C" {
    fn system(command: *const c_char) -> c_int;
    fn popen(command: *const c_char, mode: *const c_char) -> *mut u8;
    fn pclose(stream: *mut u8) -> c_int;
    fn fread(out: *mut u8, size: usize, count: usize, stream: *mut u8) -> usize;
    fn fputs(text: *const c_char, stream: *mut u8) -> c_int;
    fn fopen(path: *const c_char, mode: *const c_char) -> *mut u8;
    fn fclose(stream: *mut u8) -> c_int;
    fn chmod(path: *const c_char, mode: u32) -> c_int;
    fn access(path: *const c_char, mode: c_int) -> c_int;
    fn memcmp(a: *const u8, b: *const u8, count: usize) -> c_int;
}

unsafe fn say(name: &core::ffi::CStr, good: bool) {
    let word = if good { c"true" } else { c"false" };
    unsafe { printf(c"shell: %s %s\n".as_ptr(), name.as_ptr(), word.as_ptr()) };
}

/// Did `system(command)` end with the exit code `code`?
unsafe fn ends(command: &core::ffi::CStr, code: c_int) -> bool {
    unsafe { system(command.as_ptr()) == code << 8 }
}

pub unsafe fn run() -> c_int {
    unsafe {
        say(c"/bin/sh may be run", access(c"/bin/sh".as_ptr(), 1) == 0);
        say(c"system: there is a shell", system(core::ptr::null()) != 0);
        say(c"system: the exit code", ends(c"exit 7", 7));
        say(c"system: a pipeline", ends(c"echo a | { read v; [ \"$v\" = a ]; }", 0));
        say(c"system: redirections", ends(c"echo made > sh.out && read y < sh.out && [ \"$y\" = made ]", 0));
        say(c"system: a command that is not there", ends(c"no-such-command 2>/dev/null", 127));
        let mut text = [0u8; 32];
        let stream = popen(c"echo popen-$((6*7))".as_ptr(), c"r".as_ptr());
        let got = !stream.is_null() && fread(text.as_mut_ptr(), 1, text.len(), stream) == 9;
        let ended = !stream.is_null() && pclose(stream) == 0;
        say(c"popen: reading", got && ended && memcmp(text.as_ptr(), c"popen-42\n".as_ptr().cast(), 9) == 0);
        let stream = popen(c"read x; exit ${#x}".as_ptr(), c"w".as_ptr());
        let sent = !stream.is_null() && fputs(c"abcde\n".as_ptr(), stream) >= 0;
        say(c"popen: writing", sent && pclose(stream) == 5 << 8);
        let script = fopen(c"sh.script".as_ptr(), c"w".as_ptr());
        let written = !script.is_null() && fputs(c"#!/bin/sh\nexit 3\n".as_ptr(), script) >= 0 && fclose(script) == 0;
        // a volume without permissions (FAT) runs every file
        chmod(c"sh.script".as_ptr(), 0o755);
        say(c"a script with #!/bin/sh", written && ends(c"./sh.script", 3));
        0
    }
}

unsafe extern "C" {
    fn mkdir(path: *const c_char, mode: u32) -> c_int;
    fn rmdir(path: *const c_char) -> c_int;
    fn unlink(path: *const c_char) -> c_int;
    fn write(descriptor: c_int, buffer: *const u8, count: usize) -> isize;
}

/// `xlibc.elf exec ownsh`, on DerpOS only: a volume without `/bin/sh` gets one of its own, which the kernel's shell
/// does not stand in the way of. It stops at once where there is a real one (Linux).
pub unsafe fn own() -> c_int {
    const WRONLY: c_int = 1;
    const RDWR: c_int = 2;
    const CREAT_EXCL: c_int = 0o300;
    unsafe {
        let made = mkdir(c"/bin".as_ptr(), 0o755) == 0;
        let missing = made && open(c"/bin/sh".as_ptr(), WRONLY) == -1 && open(c"/bin/sh".as_ptr(), RDWR) == -1;
        say(c"an open for writing finds the volume alone", missing);
        if !missing {
            return 1;
        }
        let file = open(c"/bin/sh".as_ptr(), WRONLY | CREAT_EXCL, 0o755u32);
        let written = file >= 0 && write(file, b"x".as_ptr(), 1) == 1 && close(file) == 0;
        say(c"an exclusive creation makes the volume's own", written);
        let mut byte = [0u8; 4];
        let file = open(c"/bin/sh".as_ptr(), 0);
        let first = read(file, byte.as_mut_ptr(), byte.len()) == 1 && byte[0] == b'x';
        close(file);
        say(c"the volume's own goes first", first);
        let gone = unlink(c"/bin/sh".as_ptr()) == 0 && rmdir(c"/bin".as_ptr()) == 0;
        say(c"without it the kernel's is back", gone && access(c"/bin/sh".as_ptr(), 1) == 0);
        0
    }
}
