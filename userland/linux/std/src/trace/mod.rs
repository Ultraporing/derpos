//! `hello-std trace`: `ptrace` as a debugger and a system call tracer use it, on tracees that this program forks.
//! Every line says `true` on Linux too (which is what they were checked against).

mod basics;
mod hostile;
mod memory;
mod stops;
mod tree;

use std::ffi::{c_int, c_long};

pub const TRACEME: u64 = 0;
pub const PEEKDATA: u64 = 2;
pub const PEEKUSER: u64 = 3;
pub const POKEDATA: u64 = 5;
pub const POKEUSER: u64 = 6;
pub const CONT: u64 = 7;
pub const KILL: u64 = 8;
pub const SINGLESTEP: u64 = 9;
pub const GETREGS: u64 = 12;
pub const SETREGS: u64 = 13;
pub const GETFPREGS: u64 = 14;
pub const SETFPREGS: u64 = 15;
pub const ATTACH: u64 = 16;
pub const DETACH: u64 = 17;
pub const SYSCALL: u64 = 24;
pub const SETOPTIONS: u64 = 0x4200;
pub const GETEVENTMSG: u64 = 0x4201;
pub const GETSIGINFO: u64 = 0x4202;
pub const GETREGSET: u64 = 0x4204;
pub const SEIZE: u64 = 0x4206;
pub const INTERRUPT: u64 = 0x4207;
pub const GET_SYSCALL_INFO: u64 = 0x420E;
pub const SIGKILL: i32 = 9;
pub const SIGUSR1: i32 = 10;
pub const SIGUSR2: i32 = 12;
pub const SIGTRAP: i32 = 5;
pub const SIGSTOP: i32 = 19;
/// __WALL: threads and other children alike.
pub const ALL: c_int = 0x4000_0000;

unsafe extern "C" {
    pub fn syscall(number: c_long, ...) -> c_long;
    pub fn fork() -> c_int;
    pub fn raise(signal: c_int) -> c_int;
    pub fn _exit(code: c_int) -> !;
    pub fn getpid() -> c_int;
}

/// `user_regs_struct`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Regs {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub rbp: u64,
    pub rbx: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rax: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub orig_rax: u64,
    pub rip: u64,
    pub cs: u64,
    pub eflags: u64,
    pub rsp: u64,
    pub ss: u64,
    pub fs_base: u64,
    pub gs_base: u64,
    pub ds: u64,
    pub es: u64,
    pub fs: u64,
    pub gs: u64,
}

pub fn say(name: &str, good: bool) {
    println!("trace: {name} {good}");
}

pub fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

/// The raw call: the result, or minus the error number.
pub fn ptrace(request: u64, pid: i32, address: u64, data: u64) -> i64 {
    // SAFETY: the kernel checks every argument; where `data` is a pointer the callers pass one of their own
    let result = unsafe { syscall(101, request, pid as c_long, address, data) };
    if result == -1 { -(errno() as i64) } else { result }
}

/// `wait4` for `pid`: who and with which status.
pub fn wait(pid: i32) -> (i32, i32) {
    let mut status = 0;
    // SAFETY: a status word of our own
    let who = unsafe { syscall(61, pid as c_long, &mut status as *mut c_int, ALL, 0usize) };
    (who as i32, status)
}

/// The signal of a stop status (with bit 7 of a system call stop), 0 if it is none.
pub fn stopped(status: i32) -> i32 {
    if status & 0xFF == 0x7F { status >> 8 & 0xFF } else { 0 }
}

pub fn event(status: i32) -> i32 {
    status >> 16
}

pub fn exited(status: i32) -> Option<i32> {
    (status & 0x7F == 0).then_some(status >> 8 & 0xFF)
}

pub fn registers(pid: i32) -> Regs {
    let mut regs = Regs::default();
    ptrace(GETREGS, pid, 0, &mut regs as *mut Regs as u64);
    regs
}

pub fn set_registers(pid: i32, regs: &Regs) -> i64 {
    ptrace(SETREGS, pid, 0, regs as *const Regs as u64)
}

pub fn peek(pid: i32, address: u64) -> Result<u64, i64> {
    let mut word = 0u64;
    match ptrace(PEEKDATA, pid, address, &mut word as *mut u64 as u64) {
        0 => Ok(word),
        error => Err(error),
    }
}

/// `si_signo` and `si_code` of the stop.
pub fn signal_info(pid: i32) -> (i32, i32) {
    let mut info = [0i32; 32];
    ptrace(GETSIGINFO, pid, 0, info.as_mut_ptr() as u64);
    (info[0], info[2])
}

/// A child that asks to be traced, stops itself and runs `body`; its pid once it lies in that stop.
pub fn tracee(body: impl FnOnce() -> i32) -> i32 {
    // SAFETY: the child is a copy of this single threaded program and only runs `body`
    let child = unsafe { fork() };
    if child == 0 {
        ptrace(TRACEME, 0, 0, 0);
        // SAFETY: the signal stops the child for its parent
        unsafe { raise(SIGSTOP) };
        let code = body();
        // SAFETY: ends the child at once
        unsafe { _exit(code) }
    }
    let (who, status) = wait(child);
    if who != child || stopped(status) != SIGSTOP {
        println!("trace: child did not stop: {who} {status:#x}");
    }
    child
}

/// Lets the child run to its end and gives its exit code.
pub fn finish(child: i32) -> Option<i32> {
    ptrace(CONT, child, 0, 0);
    loop {
        let (who, status) = wait(child);
        if who != child {
            return None;
        }
        if stopped(status) == 0 {
            return exited(status);
        }
        ptrace(CONT, child, 0, 0);
    }
}

pub fn run() {
    basics::run();
    tree::run();
    hostile::run();
    stops::run();
    memory::run();
    println!("trace: done");
}
