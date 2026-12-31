//! `XLIBC.ELF`: a static i386 Linux program with a real C library (musl, MIT licence), for the 32 bit part of the
//! regression test. `derptool regress` builds it (`cargo
//! build --release` in this folder; needs `rustup target add i686-unknown-linux-musl`, or
//! `DERP_I686_SYSROOT` naming an unpacked `rust-std-i686-unknown-linux-musl`).
#![no_std]
#![no_main]

mod events;
mod exec;
mod faults;
mod maps;
mod shell;
mod signals;
mod sockets;
mod timers;
mod trace;

use core::ffi::{c_char, c_int};

#[link(name = "c", kind = "static")]
unsafe extern "C" {
    fn printf(format: *const c_char, ...) -> c_int;
    fn malloc(size: usize) -> *mut u8;
    fn free(memory: *mut u8);
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn __errno_location() -> *mut c_int;
    fn abort() -> !;
    fn syscall(number: c_int, ...) -> c_int;
    fn read(descriptor: c_int, buffer: *mut u8, count: usize) -> isize;
    fn close(descriptor: c_int) -> c_int;
    fn opendir(path: *const c_char) -> *mut u8;
    fn readdir(directory: *mut u8) -> *mut u8;
    fn fork() -> c_int;
    fn vfork() -> c_int;
    fn waitpid(pid: c_int, status: *mut c_int, options: c_int) -> c_int;
    fn execv(path: *const c_char, argv: *const *const c_char) -> c_int;
    fn _exit(code: c_int) -> !;
    fn sched_yield() -> c_int;
    fn strcmp(a: *const c_char, b: *const c_char) -> c_int;
    fn pthread_create(
        thread: *mut usize,
        attributes: *const u8,
        start: extern "C" fn(*mut u8) -> *mut u8,
        argument: *mut u8,
    ) -> c_int;
    fn pthread_join(thread: usize, result: *mut *mut u8) -> c_int;
    fn pthread_mutex_lock(mutex: *mut u32) -> c_int;
    fn pthread_mutex_unlock(mutex: *mut u32) -> c_int;
    fn pthread_self() -> usize;
    fn pthread_kill(thread: usize, signal: c_int) -> c_int;
    fn getpid() -> c_int;
    fn kill(pid: c_int, signal: c_int) -> c_int;
    fn raise(signal: c_int) -> c_int;
    fn pause() -> c_int;
    fn sigaction(signal: c_int, action: *const signals::Action, old: *mut signals::Action) -> c_int;
    fn sigaltstack(stack: *const usize, old: *mut usize) -> c_int;
}

/// True if the last call failed with `errno` set to `code` (musl's `syscall` gives -1 and errno, not -errno).
unsafe fn refused(result: c_int, code: c_int) -> bool {
    unsafe { result == -1 && *__errno_location() == code }
}

fn word(good: bool) -> *const c_char {
    if good { c"ok".as_ptr() } else { c"BAD".as_ptr() }
}

/// The i386 system calls that C libraries use for files and time, one by one with their old numbers (stat64, the
/// 32 bit `lseek`, `_llseek`, `time`, `gettimeofday`, `clock_gettime`, `nanosleep`, `getdents64` through readdir).
unsafe fn files() -> u32 {
    unsafe {
        let mut bad = 0;
        let mut stat = [0u32; 24];
        let file = open(c"x86.elf".as_ptr(), 0);
        let size = if syscall(197, file, stat.as_mut_ptr()) == 0 { stat[11] } else { 0 };
        let regular = stat[4] & 0o170000 == 0o100000 && stat[12] == 0 && size >= 64;
        let mut by_path = [0u32; 24];
        let same = syscall(195, c"x86.elf".as_ptr(), by_path.as_mut_ptr()) == 0 && by_path[11] == size;
        bad += (!regular || !same) as u32;
        // end, back from the end, start; a position before the start is refused; a bad address too
        let end = syscall(19, file, 0, 2);
        let back = syscall(19, file, -4i32, 2);
        let mut magic = [0u8; 4];
        let start = syscall(19, file, 0, 0);
        let got = read(file, magic.as_mut_ptr(), 4);
        bad += (end as u32 != size || back as u32 != size - 4 || start != 0 || got != 4 || magic != *b"\x7fELF") as u32;
        bad += (!refused(syscall(19, file, -1i32, 0), 22)) as u32;
        let mut position = 0u64;
        let far = syscall(140, file, 0, 8, &mut position as *mut u64, 0); // _llseek to 8
        bad += (far != 0 || position != 8) as u32;
        let (high, mut unused) = (0xFFFF_FFF0u32, [0u32; 24]);
        bad += (!refused(syscall(197, file, high), 14) || !refused(syscall(195, high, unused.as_mut_ptr()), 14)) as u32;
        bad += !refused(syscall(195, c"nothing.there".as_ptr(), stat.as_mut_ptr()), 2) as u32;
        // readlink: no links there, so "not one" for a file and "not there" otherwise, by both calls
        let mut link = [0u8; 16];
        let target = link.as_mut_ptr();
        bad += !refused(syscall(85, c"x86.elf".as_ptr(), target, 16), 22) as u32;
        bad += !refused(syscall(85, c"nothing.there".as_ptr(), target, 16), 2) as u32;
        bad += !refused(syscall(305, -100i32, c"x86.elf".as_ptr(), target, 16), 22) as u32;
        close(file);
        printf(c"libc: files %s size>0 %d\n".as_ptr(), word(bad == 0), (size > 0) as c_int);
        // time: a second count, the same from time() and gettimeofday(), and the clock moves over a nanosleep of 30 ms
        let (mut tv, mut before, mut after) = ([0u32; 2], [0u32; 2], [0u32; 2]);
        let now = syscall(13, 0);
        let seconds = syscall(78, tv.as_mut_ptr(), 0) == 0 && tv[0] as i32 - now <= 1;
        let sleep = [0u32, 30_000_000];
        syscall(265, 1, before.as_mut_ptr());
        let slept = syscall(162, sleep.as_ptr(), 0);
        syscall(265, 1, after.as_mut_ptr());
        let millis = |t: [u32; 2]| t[0] as u64 * 1000 + t[1] as u64 / 1_000_000;
        let moved = millis(after) - millis(before);
        let wrong =
            !refused(syscall(265, 99, before.as_mut_ptr()), 22) || !refused(syscall(265, 1, 0xFFFF_FFF0u32), 14);
        let sleeping = word(slept == 0 && (20..2000).contains(&moved));
        printf(c"libc: time %s sleep %s\n".as_ptr(), word(seconds && !wrong), sleeping);
        // readdir goes through getdents64
        let directory = opendir(c"/".as_ptr());
        let mut entries = 0;
        while !directory.is_null() && !readdir(directory).is_null() {
            entries += 1;
        }
        printf(c"libc: dir %s\n".as_ptr(), word(entries >= 3));
        bad
    }
}

/// fork, vfork, waitpid, wait4 and execve of the 32 bit calls; the child that execs runs this program again as `execd`.
unsafe fn processes() {
    unsafe {
        let mut bad = 0;
        static mut COPY: u32 = 1;
        // fork: the child has a copy of the memory and ends with 5; the parent collects it
        let pid = fork();
        if pid == 0 {
            COPY = 2;
            _exit(5);
        }
        let mut status = 0;
        let got = waitpid(pid, &mut status, 0);
        bad += (pid <= 0 || got != pid || status != 5 << 8 || COPY != 1) as u32;
        // nothing left to wait for
        bad += (waitpid(-1, &mut status, 0) != -1 || *__errno_location() != 10) as u32;
        // vfork, collected with wait4 and a usage record that is cleared
        let child = vfork();
        if child == 0 {
            _exit(6);
        }
        let mut usage = [0xAAu32; 18];
        let got = syscall(114, -1i32, &mut status as *mut c_int, 0, usage.as_mut_ptr());
        bad += (got != child || status != 6 << 8 || usage != [0; 18]) as u32;
        printf(c"libc: fork %s\n".as_ptr(), word(bad == 0));
        // execve: the child becomes this program with another argument, and ends with the code 9
        let pid = fork();
        if pid == 0 {
            let argv = [c"xlibc.elf".as_ptr(), c"execd".as_ptr(), core::ptr::null()];
            execv(c"xlibc.elf".as_ptr(), argv.as_ptr());
            _exit(99);
        }
        let got = waitpid(pid, &mut status, 0);
        let mut worse = (got != pid || status != 9 << 8) as u32;
        // a program that is not there, a bad status address, impossible options
        let none = [c"x".as_ptr(), core::ptr::null()];
        worse += (execv(c"nothing.there".as_ptr(), none.as_ptr()) != -1 || *__errno_location() != 2) as u32;
        let pid = fork();
        if pid == 0 {
            _exit(0);
        }
        worse += !refused(syscall(114, pid, 0xFFFF_FFF0u32, 0, 0), 14) as u32;
        worse += !refused(syscall(114, pid, 0, 0x100, 0), 22) as u32;
        worse += !refused(syscall(114, pid, 0, 0, 0xFFFF_FFF0u32), 14) as u32;
        waitpid(pid, &mut status, 0);
        printf(c"libc: exec %s\n".as_ptr(), word(worse == 0));
    }
}

static mut LOCK: [u32; 6] = [0; 6];
static mut TOTAL: u32 = 0;
static mut WRONG: u32 = 0;

extern "C" fn worker(number: *mut u8) -> *mut u8 {
    unsafe {
        // errno is thread local: another thread's value must not show up here
        let own = number as usize as c_int;
        *__errno_location() = own;
        for _ in 0..2000 {
            pthread_mutex_lock((&raw mut LOCK).cast());
            TOTAL += 1;
            pthread_mutex_unlock((&raw mut LOCK).cast());
            if *__errno_location() != own {
                WRONG += 1;
            }
            if TOTAL % 64 == 0 {
                sched_yield();
            }
        }
        number
    }
}

/// pthreads on clone with CLONE_VM, thread local storage through set_thread_area and futexes for mutex and join.
unsafe fn threads() {
    unsafe {
        let mut ids = [0usize; 4];
        let mut made = 0;
        for (i, id) in ids.iter_mut().enumerate() {
            made += (pthread_create(id, core::ptr::null(), worker, (i + 1) as *mut u8) == 0) as u32;
        }
        let mut joined = 0;
        for id in ids {
            let mut result = core::ptr::null_mut();
            joined += (pthread_join(id, &mut result) == 0 && !result.is_null()) as u32;
        }
        let ok = made == 4 && joined == 4 && TOTAL == 8000 && WRONG == 0;
        printf(c"libc: threads %s total %u\n".as_ptr(), word(ok), TOTAL);
        // a thread without a stack is refused, a descriptor that asks for code too
        let flags = 0x100 | 0x200 | 0x400 | 0x800 | 0x10000; // CLONE_VM, FS, FILES, SIGHAND, THREAD
        let refused_stack = refused(syscall(120, flags, 0, 0, 0, 0), 22);
        printf(c"libc: clone %s\n".as_ptr(), word(refused_stack));
    }
}

/// The prebuilt `core` names it where one of its panics is not inlined; nothing unwinds here (`panic = "abort"`).
#[unsafe(no_mangle)]
extern "C" fn rust_eh_personality() {}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { abort() }
}

/// Fills `size` bytes from the heap and adds them up again; 0 if there was no memory.
unsafe fn fill(size: usize) -> u32 {
    unsafe {
        let memory = malloc(size);
        if memory.is_null() {
            return 0;
        }
        for i in 0..size {
            memory.add(i).write_volatile(1);
        }
        let sum = (0..size).map(|i| memory.add(i).read_volatile() as u32).sum();
        free(memory);
        sum
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn main(argc: c_int, argv: *const *const c_char) -> c_int {
    unsafe {
        if argc > 1 {
            let mode = *argv.add(1);
            if strcmp(mode, c"execd".as_ptr()) == 0 {
                printf(c"libc: execd %d\n".as_ptr(), argc);
                return 9;
            } else if strcmp(mode, c"proc".as_ptr()) == 0 {
                processes();
            } else if strcmp(mode, c"signals".as_ptr()) == 0 {
                signals::run();
            } else if strcmp(mode, c"events".as_ptr()) == 0 {
                events::run();
            } else if strcmp(mode, c"faults".as_ptr()) == 0 {
                faults::run();
            } else if strcmp(mode, c"threads".as_ptr()) == 0 {
                threads();
            } else if strcmp(mode, c"sockets".as_ptr()) == 0 {
                sockets::run();
            } else if strcmp(mode, c"maps".as_ptr()) == 0 {
                maps::run();
            } else if strcmp(mode, c"trace".as_ptr()) == 0 {
                trace::run();
            } else if strcmp(mode, c"exec".as_ptr()) == 0 {
                return exec::run(argc, argv);
            } else if strcmp(mode, c"timers".as_ptr()) == 0 {
                timers::run();
            }
            return 7;
        }
        printf(c"libc: hello %d %.3f\n".as_ptr(), 32 as c_int, core::hint::black_box(2.5f64));
        // a small block comes from the heap, a big one from a mapping of its own
        printf(c"libc: heap %u %u\n".as_ptr(), fill(1000), fill(3 << 20));
        // errno lives in the thread local storage
        let file = open(c"nothing.there".as_ptr(), 0);
        printf(c"libc: open %d errno %d\n".as_ptr(), file, *__errno_location());
        files();
    }
    7
}
