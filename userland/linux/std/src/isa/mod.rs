//! `hello-std isa`: every instruction set extension that a ring 3 program may use, executed when CPUID names it, and
//! the state behind them kept across task switches, signals and fork. Each instruction runs in a child of its own, so
//! that a fault is a named failure and not the end of the test. Runs on Linux too.

mod frames;
pub mod perf;
mod probes;
mod state;

use std::arch::x86_64::{__cpuid, __cpuid_count, CpuidResult};

unsafe extern "C" {
    fn fork() -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn _exit(code: i32) -> !;
}

pub const SIGILL: i32 = 4;
pub const SIGSEGV: i32 = 11;

/// A CPUID leaf, zeros if the processor does not have it.
pub fn leaf(number: u32, sub: u32) -> CpuidResult {
    if number <= __cpuid(number & 0x8000_0000).eax {
        __cpuid_count(number, sub)
    } else {
        CpuidResult { eax: 0, ebx: 0, ecx: 0, edx: 0 }
    }
}

/// Runs `act` in a child: 0 if it returned, else the signal that ended it.
pub fn in_child(act: impl FnOnce()) -> i32 {
    // SAFETY: the child only runs `act` and leaves
    let child = unsafe { fork() };
    if child == 0 {
        act();
        unsafe { _exit(0) }
    }
    let mut status = 0;
    // SAFETY: a valid status word
    unsafe { waitpid(child, &mut status, 0) };
    // a signal, or the exit code of a program that a signal ended
    match (status & 0x7F, status >> 8 & 0xFF) {
        (0, code) if code > 128 => code - 128,
        (0, code) => code,
        (signal, _) => signal,
    }
}

/// A system call with up to four arguments.
pub fn syscall(number: u64, a: [u64; 4]) -> i64 {
    let result: i64;
    // SAFETY: the callers pass pointers of their own, of the size the call takes
    unsafe {
        std::arch::asm!("syscall", inlateout("rax") number as i64 => result, in("rdi") a[0], in("rsi") a[1],
            in("rdx") a[2], in("r10") a[3], out("rcx") _, out("r11") _, options(nostack))
    }
    result
}

pub fn run() {
    let mut failed = probes::run();
    failed += state::run();
    failed += frames::run();
    failed += perf::run();
    println!("isa: done, {failed} failed");
}
