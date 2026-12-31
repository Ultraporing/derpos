//! System call stops, registers, memory, breakpoints, watchpoints, single steps, signals and vector registers.

use super::*;
use std::arch::asm;
use std::ffi::c_int;
use std::sync::atomic::{AtomicU64, Ordering};

static VALUE: AtomicU64 = AtomicU64::new(0x1111_2222_3333_4444);
static WATCHED: AtomicU64 = AtomicU64::new(0);
static HANDLED: AtomicU64 = AtomicU64::new(0);

#[inline(never)]
extern "C" fn target(x: u64) -> u64 {
    std::hint::black_box(x + 1)
}

/// A call with arguments that are easy to tell: write to a descriptor that is not there.
fn odd_write() -> i64 {
    // SAFETY: the descriptor is no one's, nothing is read
    let result = unsafe { syscall(1, 1000usize, VALUE.as_ptr(), 5usize) };
    if result == -1 { -(errno() as i64) } else { result }
}

fn syscall_stops() {
    let child = tracee(|| {
        let first = odd_write();
        let second = odd_write();
        // SAFETY: as above; the tracer turns this into another call
        let third = unsafe { syscall(110) };
        (first == -9) as i32 | ((second == 1234) as i32) << 1 | ((third == unsafe { getpid() } as i64) as i32) << 2
    });
    ptrace(SETOPTIONS, child, 0, 1); // TRACESYSGOOD
    // past what is left of `raise` to the entry of the first write
    let (mut status, mut entry) = (0, Regs::default());
    for _ in 0..16 {
        ptrace(SYSCALL, child, 0, 0);
        status = wait(child).1;
        entry = registers(child);
        if entry.orig_rax == 1 {
            break;
        }
    }
    say("syscall entry stop", stopped(status) == SIGTRAP | 0x80 && entry.orig_rax == 1 && entry.rax as i64 == -38);
    say("syscall arguments", entry.rdi == 1000 && entry.rsi == VALUE.as_ptr() as u64 && entry.rdx == 5);
    say("registers of a 64 bit program", entry.cs == 0x33 && entry.ss == 0x2B && entry.fs_base != 0);
    let mut info = [0u64; 11];
    let length = ptrace(GET_SYSCALL_INFO, child, 88, info.as_mut_ptr() as u64);
    say("syscall info at entry", length == 80 && info[0] as u8 == 1 && info[3] == 1 && info[4] == 1000);
    ptrace(SYSCALL, child, 0, 0);
    let (_, status) = wait(child);
    let exit = registers(child);
    say("syscall exit stop", stopped(status) == SIGTRAP | 0x80 && exit.orig_rax == 1 && exit.rax as i64 == -9);
    let length = ptrace(GET_SYSCALL_INFO, child, 88, info.as_mut_ptr() as u64);
    say("syscall info at exit", length == 33 && info[0] as u8 == 2 && info[3] as i64 == -9 && info[4] as u8 == 1);
    // the second one is skipped with a result of the tracer's
    ptrace(SYSCALL, child, 0, 0);
    wait(child);
    let mut regs = registers(child);
    (regs.orig_rax, regs.rax) = (u64::MAX, 1234);
    set_registers(child, &regs);
    ptrace(SYSCALL, child, 0, 0);
    wait(child);
    // the third becomes getpid
    ptrace(SYSCALL, child, 0, 0);
    wait(child);
    let mut regs = registers(child);
    let third = regs.orig_rax == 110;
    regs.orig_rax = 39;
    set_registers(child, &regs);
    say("syscall skipped and replaced", third && finish(child) == Some(7));
}

fn memory_and_breakpoints() {
    let child = tracee(|| {
        let value = VALUE.load(Ordering::SeqCst);
        let got = target(41);
        WATCHED.store(5, Ordering::SeqCst);
        let after = target(1);
        (value == 0x5555) as i32 | ((got == 42) as i32) << 1 | ((after == 2) as i32) << 2
    });
    let address = VALUE.as_ptr() as u64;
    say("peek memory", peek(child, address) == Ok(0x1111_2222_3333_4444));
    say("poke memory", ptrace(POKEDATA, child, address, 0x5555) == 0 && peek(child, address) == Ok(0x5555));
    say("own memory untouched", VALUE.load(Ordering::SeqCst) == 0x1111_2222_3333_4444);
    // an int3 written into read only code
    let code = target as extern "C" fn(u64) -> u64 as usize as u64;
    let original = peek(child, code).unwrap_or(0);
    let patched = ptrace(POKEDATA, child, code, original & !0xFF | 0xCC) == 0;
    ptrace(CONT, child, 0, 0);
    let (_, status) = wait(child);
    let mut regs = registers(child);
    say("breakpoint in code", patched && stopped(status) == SIGTRAP && regs.rip == code + 1 && regs.rdi == 41);
    say("breakpoint signal info", signal_info(child) == (SIGTRAP, 0x80));
    ptrace(POKEDATA, child, code, original);
    regs.rip = code;
    set_registers(child, &regs);
    ptrace(SINGLESTEP, child, 0, 0);
    let (_, status) = wait(child);
    let after = registers(child);
    say("single step", stopped(status) == SIGTRAP && after.rip > code && after.rip < code + 16);
    say("single step signal info", signal_info(child) == (SIGTRAP, 2) && after.eflags & 0x100 == 0);
    // a write watchpoint of 8 bytes, then an execute breakpoint: struct user's debug registers
    let watched = WATCHED.as_ptr() as u64;
    let set = ptrace(POKEUSER, child, 848, watched) == 0 && ptrace(POKEUSER, child, 848 + 56, 0x9_0001) == 0;
    ptrace(CONT, child, 0, 0);
    let (_, status) = wait(child);
    let mut dr6 = 0u64;
    ptrace(PEEKUSER, child, 848 + 48, &mut dr6 as *mut u64 as u64);
    let hit = stopped(status) == SIGTRAP && dr6 & 0xF == 1 && peek(child, watched) == Ok(5);
    say("hardware watchpoint", set && hit && signal_info(child) == (SIGTRAP, 4));
    ptrace(POKEUSER, child, 848 + 56, 0);
    ptrace(POKEUSER, child, 848, code);
    ptrace(POKEUSER, child, 848 + 56, 1);
    ptrace(CONT, child, 0, 0);
    let (_, status) = wait(child);
    say("hardware breakpoint", stopped(status) == SIGTRAP && registers(child).rip == code);
    ptrace(POKEUSER, child, 848 + 56, 0);
    say("tracee goes on after them", finish(child) == Some(7));
}

extern "C" fn on_signal(signal: c_int) {
    HANDLED.fetch_add(1 << (8 * (signal == SIGUSR2) as u64), Ordering::SeqCst);
}

#[repr(C)]
struct Action {
    handler: usize,
    mask: [u64; 16],
    flags: c_int,
    restorer: usize,
}

unsafe extern "C" {
    fn sigaction(signal: c_int, new: *const Action, old: *mut Action) -> c_int;
}

fn signal_choices() {
    let child = tracee(|| {
        // SAFETY: a handler that only counts
        unsafe {
            let mut action: Action = std::mem::zeroed();
            action.handler = on_signal as extern "C" fn(c_int) as usize;
            sigaction(SIGUSR1, &action, std::ptr::null_mut());
            sigaction(SIGUSR2, &action, std::ptr::null_mut());
            for _ in 0..3 {
                raise(SIGUSR1);
            }
        }
        HANDLED.load(Ordering::SeqCst) as i32
    });
    let mut seen = 0;
    ptrace(CONT, child, 0, 0);
    for give in [0, SIGUSR1, SIGUSR2] {
        let (_, status) = wait(child);
        seen += (stopped(status) == SIGUSR1) as i32;
        ptrace(CONT, child, 0, give as u64);
    }
    let (_, status) = wait(child);
    // one handled as itself (1), one as the other signal (0x100 is cut off by the exit code)
    say("signals taken, passed and replaced", seen == 3 && exited(status) == Some(1));
}

fn vector_registers() {
    let child = tracee(|| {
        let (low, high): (u64, u64);
        // SAFETY: xmm0 is loaded, the trap lets the tracer change it, then it is read
        unsafe {
            asm!(
                "movq xmm0, {value}", "int3", "movq {low}, xmm0", "psrldq xmm0, 8", "movq {high}, xmm0",
                value = in(reg) 0xAAAAu64, low = out(reg) low, high = out(reg) high, out("xmm0") _,
            );
        }
        (low == 0xBBBB) as i32 | ((high == 0xCCCC) as i32) << 1
    });
    ptrace(CONT, child, 0, 0);
    wait(child);
    let mut fx = [0u64; 64];
    let got = ptrace(GETFPREGS, child, 0, fx.as_mut_ptr() as u64) == 0;
    say("read vector registers", got && fx[20] == 0xAAAA);
    let mut xsave = vec![0u64; 4096];
    let mut vector = [xsave.as_mut_ptr() as u64, 8 * 4096];
    let result = ptrace(GETREGSET, child, 0x202, vector.as_mut_ptr() as u64);
    // XCR0 lies in the software bytes of the legacy area
    let xstate = result == 0 && vector[1] >= 576 && xsave[58] & 3 == 3 && xsave[20] == 0xAAAA;
    say("xsave state", xstate || result == -19);
    (fx[20], fx[21]) = (0xBBBB, 0xCCCC);
    ptrace(SETFPREGS, child, 0, fx.as_ptr() as u64);
    say("write vector registers", finish(child) == Some(3));
}

pub fn run() {
    syscall_stops();
    memory_and_breakpoints();
    signal_choices();
    vector_registers();
}
