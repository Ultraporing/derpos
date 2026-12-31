//! The environment of a 32 bit program, and `alarm`/`setitimer` with their 32 bit times (by the i386 numbers).

use super::*;

#[link(name = "c", kind = "static")]
unsafe extern "C" {
    fn getenv(name: *const c_char) -> *const c_char;
    fn signal(number: c_int, handler: extern "C" fn(c_int)) -> usize;
    fn setenv(name: *const c_char, value: *const c_char, overwrite: c_int) -> c_int;
}

static mut RINGS: u32 = 0;

extern "C" fn rang(_: c_int) {
    unsafe { core::ptr::write_volatile(&raw mut RINGS, rings() + 1) };
}

fn rings() -> u32 {
    unsafe { core::ptr::read_volatile(&raw const RINGS) }
}

unsafe fn is(name: &core::ffi::CStr, value: &core::ffi::CStr) -> bool {
    unsafe {
        let found = getenv(name.as_ptr());
        !found.is_null() && strcmp(found, value.as_ptr()) == 0
    }
}

pub unsafe fn run() {
    unsafe {
        // what `execv` hands on reaches the program it starts
        if is(c"HANDED", c"on") {
            printf(c"libc: env handed on %s\n".as_ptr(), word(is(c"HOME", c"/root")));
            return;
        }
        let env = is(c"HOME", c"/root") && is(c"TERM", c"linux") && !getenv(c"PATH".as_ptr()).is_null();
        printf(c"libc: env %s\n".as_ptr(), word(env));
        // setuid32, setgid32 and capget by their i386 numbers
        let mut header = [0x2008_0522u32, 0];
        let mut capabilities = [0u32; 6];
        let root = syscall(213, 0) == 0
            && syscall(214, 0) == 0
            && refused(syscall(213, 1000), 1)
            && syscall(184, header.as_mut_ptr(), capabilities.as_mut_ptr()) == 0
            && capabilities[0] == u32::MAX;
        printf(c"libc: root %s\n".as_ptr(), word(root));
        signal(14, rang);
        // alarm (27), then setitimer (104) every 100 ms
        let once = syscall(27, 1) == 0 && pause() == -1 && rings() == 1;
        let every = [0i32, 100_000, 0, 100_000];
        let mut old = [9i32; 4];
        let set = syscall(104, 0, every.as_ptr(), old.as_mut_ptr()) == 0 && old == [0; 4];
        while rings() < 3 {
            sched_yield();
        }
        let mut now = [9i32; 5];
        let got = syscall(105, 0, now.as_mut_ptr()) == 0 && now[..3] == [0, 100_000, 0] && now[4] == 9;
        let refused_all = syscall(104, 0, 0, 0) == 0
            && refused(syscall(105, 0, 0xFFFF_F000u32), 14)
            && refused(syscall(104, 0, 0xFFFF_F000u32, 0), 14)
            && refused(syscall(104, 2, every.as_ptr(), 0), 22);
        // nanosleep (162) says what was left when a signal ends it
        let mut left = [0i32; 2];
        let five = [5i32, 0];
        let woken = syscall(27, 1) == 0 && refused(syscall(162, five.as_ptr(), left.as_mut_ptr()), 4);
        let slept = woken && left[0] >= 3 && left[0] <= 4;
        printf(c"libc: timers %s\n".as_ptr(), word(once && set && got && refused_all && slept));
        setenv(c"HANDED".as_ptr(), c"on".as_ptr(), 1);
        let arguments = [c"xlibc.elf".as_ptr(), c"timers".as_ptr(), core::ptr::null()];
        execv(c"xlibc.elf".as_ptr(), arguments.as_ptr());
    }
}
