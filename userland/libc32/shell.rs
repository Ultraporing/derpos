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
