//! `hello-std faults`: CPU faults as signals with Linux's x86-64 frame, `SA_RESTART`, `sigsuspend` and SIGCHLD.
//! Runs the same on Linux and on DerpOS.

use std::arch::asm;
use std::ffi::c_int;

const SIGILL: c_int = 4;
const SIGTRAP: c_int = 5;
const SIGFPE: c_int = 8;
const SIGUSR1: c_int = 10;
const SIGSEGV: c_int = 11;
const SIGCHLD: c_int = 17;
const SA_SIGINFO: c_int = 4;
const SA_ONSTACK: c_int = 0x0800_0000;
const SA_RESTART: c_int = 0x1000_0000;

/// musl's `struct sigaction`.
#[repr(C)]
struct Action {
    handler: usize,
    mask: [u64; 16],
    flags: c_int,
    restorer: usize,
}

unsafe extern "C" {
    fn sigaction(signal: c_int, new: *const Action, old: *mut Action) -> c_int;
    fn sigprocmask(how: c_int, set: *const [u64; 16], old: *mut [u64; 16]) -> c_int;
    fn sigsuspend(mask: *const [u64; 16]) -> c_int;
    fn sigaltstack(new: *const [usize; 3], old: *mut [usize; 3]) -> c_int;
    fn fork() -> c_int;
    fn getpid() -> c_int;
    fn kill(pid: c_int, signal: c_int) -> c_int;
    fn waitpid(pid: c_int, status: *mut c_int, options: c_int) -> c_int;
    fn pipe(ends: *mut [c_int; 2]) -> c_int;
    fn read(descriptor: c_int, buffer: *mut u8, count: usize) -> isize;
    fn write(descriptor: c_int, buffer: *const u8, count: usize) -> isize;
    fn close(descriptor: c_int) -> c_int;
    fn usleep(microseconds: u32) -> c_int;
    fn _exit(code: c_int) -> !;
}

/// Words of `ucontext`: the registers of `sigcontext` start at 5.
const RCX: usize = 5 + 14;
const RIP: usize = 5 + 16;
const TRAPNO: usize = 5 + 20;

/// Signal, code, address and trap number of the last fault; then the counters of the other handlers.
static mut SEEN: [u64; 4] = [0; 4];
static mut HITS: u64 = 0;
static mut CHILD: [u64; 3] = [0; 3];
static mut ALT: [u8; 32768] = [0; 32768];

extern "C" fn faulted(signal: c_int, info: *const u32, context: *mut u64) {
    unsafe {
        let address = info.add(4).cast::<u64>().read();
        let words = [signal as u64, *info.add(2) as u64, address, *context.add(TRAPNO)];
        (&raw mut SEEN).write_volatile(words);
        // a handler may use vector registers: the interrupted code gets its own back
        asm!("pxor xmm7, xmm7", out("xmm7") _);
        if signal != SIGTRAP {
            *context.add(RIP) = *context.add(RCX);
        }
    }
}

fn seen() -> [u64; 4] {
    unsafe { (&raw const SEEN).read_volatile() }
}

unsafe fn catch(signal: c_int, handler: usize, flags: c_int) {
    let action = Action { handler, mask: [0; 16], flags, restorer: 0 };
    unsafe { sigaction(signal, &action, std::ptr::null_mut()) };
}

unsafe fn faults() {
    unsafe {
        for signal in [SIGILL, SIGTRAP, SIGFPE, SIGSEGV] {
            catch(signal, faulted as *const () as usize, SA_SIGINFO);
        }
        let kept: u64;
        asm!(
            "movq xmm7, {value}",
            "lea rcx, [rip + 2f]",
            "mov dword ptr [0x10], 1",
            "2:",
            "movq {value}, xmm7",
            value = inout(reg) 0x1234_5678u64 => kept,
            out("rcx") _,
            out("xmm7") _,
        );
        let segv = seen() == [11, 1, 0x10, 14] && kept == 0x1234_5678;
        asm!("lea rcx, [rip + 2f]", "div edi", "2:", inout("eax") 1 => _, inout("edx") 0 => _, in("edi") 0, out("rcx") _);
        let fpe = seen()[..2] == [8, 1] && seen()[3] == 0;
        asm!("lea rcx, [rip + 2f]", "ud2", "2:", out("rcx") _);
        let ill = seen()[..2] == [4, 2] && seen()[3] == 6;
        asm!("int3");
        let trap = seen()[..2] == [5, 128] && seen()[3] == 3;
        println!("faults: segv {segv} fpe {fpe} ill {ill} trap {trap}");
    }
}

extern "C" fn overflowed(_: c_int) {
    let local = 0u8;
    let base = (&raw const ALT) as usize;
    let inside = (base..base + 32768).contains(&(std::hint::black_box(&local) as *const u8 as usize));
    unsafe { _exit(if inside { 21 } else { 22 }) }
}

#[allow(unconditional_recursion)]
fn deeper(n: u64) -> u64 {
    let buffer = std::hint::black_box([n; 128]);
    deeper(n + 1) + buffer[17]
}

/// Runs `child` in a forked process and gives back its wait status.
unsafe fn status_of(child: unsafe fn()) -> c_int {
    unsafe {
        let pid = fork();
        if pid == 0 {
            child();
            _exit(0);
        }
        let mut status = -1;
        waitpid(pid, &mut status, 0);
        status
    }
}

unsafe fn stack_overflow() {
    unsafe {
        let stack = [(&raw mut ALT) as usize, 0, 32768];
        sigaltstack(&stack, std::ptr::null_mut());
        catch(SIGSEGV, overflowed as *const () as usize, SA_ONSTACK);
        std::hint::black_box(deeper(0));
    }
}

unsafe fn unhandled() {
    unsafe {
        catch(SIGSEGV, 0, 0);
        asm!("mov dword ptr [0x10], 1");
    }
}

/// A frame whose context asks for a vector image at a kernel address: the program ends, nothing else.
unsafe fn forged() {
    extern "C" fn forge(_: c_int, _: *const u32, context: *mut u64) {
        unsafe { *context.add(5 + 23) = 0x10_0000 }
    }
    unsafe {
        catch(SIGUSR1, forge as *const () as usize, SA_SIGINFO);
        kill(getpid(), SIGUSR1);
    }
}

extern "C" fn counted(_: c_int) {
    unsafe { HITS += 1 }
}

/// A read from an empty pipe that a signal interrupts, then gets a byte.
unsafe fn read_across_signal(flags: c_int) -> (isize, i32) {
    unsafe {
        catch(SIGUSR1, counted as *const () as usize, flags);
        let mut ends = [0; 2];
        pipe(&mut ends);
        let parent = getpid();
        let pid = fork();
        if pid == 0 {
            usleep(100_000);
            kill(parent, SIGUSR1);
            usleep(200_000);
            write(ends[1], b"x".as_ptr(), 1);
            _exit(0);
        }
        let mut byte = 0u8;
        let got = read(ends[0], &mut byte, 1);
        let error = if got < 0 { std::io::Error::last_os_error().raw_os_error().unwrap_or(0) } else { 0 };
        waitpid(pid, std::ptr::null_mut(), 0);
        close(ends[0]);
        close(ends[1]);
        (got, error)
    }
}

extern "C" fn child_gone(_: c_int, info: *const u32, _: *mut u64) {
    unsafe {
        (&raw mut CHILD).write_volatile([*info.add(2) as u64, *info.add(4) as u64, *info.add(6) as u64]);
    }
}

unsafe fn suspend_and_child() {
    unsafe {
        catch(SIGCHLD, child_gone as *const () as usize, SA_SIGINFO);
        let mut set = [0u64; 16];
        set[0] = 1 << (SIGCHLD - 1);
        sigprocmask(0, &set, std::ptr::null_mut());
        let pid = fork();
        if pid == 0 {
            _exit(6);
        }
        let result = sigsuspend(&[0; 16]);
        let interrupted = result == -1 && std::io::Error::last_os_error().raw_os_error() == Some(4);
        let mut mask = [0u64; 16];
        sigprocmask(0, std::ptr::null(), &mut mask);
        let child = (&raw const CHILD).read_volatile() == [1, pid as u64, 6];
        println!("faults: sigsuspend {} sigchld {child}", interrupted && mask[0] == set[0]);
        waitpid(pid, std::ptr::null_mut(), 0);
    }
}

pub fn run() {
    unsafe {
        faults();
        let (alt, plain, bad) = (status_of(stack_overflow), status_of(unhandled), status_of(forged));
        println!("faults: fatal {} {plain} {bad}", alt >> 8);
        let (got, _) = read_across_signal(SA_RESTART);
        println!("faults: restart {}", got == 1 && (&raw const HITS).read_volatile() == 1);
        let (got, error) = read_across_signal(0);
        println!("faults: interrupt {}", got == -1 && error == 4 && (&raw const HITS).read_volatile() == 2);
        suspend_and_child();
    }
}
