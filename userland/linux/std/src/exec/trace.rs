//! `execve` between the two modes under `ptrace`: the exec stop, what the registers and `PTRACE_GET_SYSCALL_INFO`
//! show, the calls after it, and a thread that is not the first one.

use super::*;
use crate::trace::{
    self, ALL, CONT, GET_SYSCALL_INFO, GETEVENTMSG, GETREGSET, PEEKDATA, SEIZE, SETOPTIONS, SIGSTOP, SIGTRAP, SYSCALL,
    ptrace, stopped, tracee, wait,
};

const SYSGOOD: u64 = 1;
const TRACECLONE: u64 = 8;
const TRACEEXEC: u64 = 0x10;
const EVENT_EXEC: i32 = 4;
const EVENT_CLONE: i32 = 3;
const I386: u32 = 0x4000_0003;
const X86_64: u32 = 0xC000_003E;

/// The register set as the tracee's mode has it: its bytes and how many.
fn register_set(pid: i32) -> ([u64; 27], usize) {
    let mut words = [0u64; 27];
    let mut iovec = [words.as_mut_ptr() as u64, size_of_val(&words) as u64];
    ptrace(GETREGSET, pid, 1, iovec.as_mut_ptr() as u64);
    (words, iovec[1] as usize)
}

/// (stop kind, architecture) of `PTRACE_GET_SYSCALL_INFO`.
fn call_info(pid: i32) -> (u8, u32) {
    let mut info = [0u64; 11];
    ptrace(GET_SYSCALL_INFO, pid, size_of_val(&info) as u64, info.as_mut_ptr() as u64);
    (info[0] as u8, (info[0] >> 32) as u32)
}

/// Is the tracee stopped as a program of the mode `compat` in its `execve`, with `result` in its result register?
fn shows(pid: i32, compat: bool, result: i32) -> bool {
    let (words, length) = register_set(pid);
    let all = trace::registers(pid);
    let number = if compat { 11 } else { 59 };
    let set = match compat {
        // user_regs_struct of i386: eax is word 6, orig_eax 11, cs 13
        true => {
            let word = |i: usize| (words[i / 2] >> (32 * (i % 2))) as u32;
            length == 68 && word(6) == result as u32 && word(11) == number && word(13) == 0x23 && word(10) == 0
        }
        false => length == 216 && words[10] == result as u64 && words[15] == u64::from(number) && words[17] == 0x33,
    };
    let cs = if compat { 0x23 } else { 0x33 };
    set && all.cs == cs && all.orig_rax == u64::from(number) && all.rbx == 0 && all.r15 == 0
}

fn exec_event(pid: i32, former: i32) -> bool {
    let (who, status) = wait(pid);
    let mut message = 0u64;
    ptrace(GETEVENTMSG, pid, 0, &mut message as *mut u64 as u64);
    who == pid && status >> 8 == SIGTRAP | EVENT_EXEC << 8 && message == former as u64
}

/// Runs the tracee on to its next system call stop; the stop's signal.
fn next_call(pid: i32) -> i32 {
    ptrace(SYSCALL, pid, 0, 0);
    stopped(wait(pid).1)
}

/// Follows one `execve` into the mode `compat` with system call stops.
fn follow(pid: i32, compat: bool, name: &str) {
    let before = if compat { 59 } else { 11 };
    let mut entered = false;
    for _ in 0..200 {
        if next_call(pid) != SIGTRAP | 0x80 {
            break;
        }
        if trace::registers(pid).orig_rax == before {
            entered = true;
            break;
        }
    }
    say(&format!("{name}: entry of execve"), entered);
    ptrace(SYSCALL, pid, 0, 0);
    say(&format!("{name}: exec event"), exec_event(pid, pid));
    let arch = if compat { I386 } else { X86_64 };
    // the call has not returned yet at its event: -ENOSYS
    say(&format!("{name}: registers at the event"), shows(pid, compat, -38));
    let exit = next_call(pid) == SIGTRAP | 0x80;
    say(&format!("{name}: exit stop"), exit && shows(pid, compat, 0) && call_info(pid) == (2, arch));
    let entry = next_call(pid) == SIGTRAP | 0x80;
    say(&format!("{name}: a call of the new program"), entry && call_info(pid) == (1, arch));
    let top = trace::registers(pid).rsp;
    let mut word = 0u64;
    let peeked = ptrace(PEEKDATA, pid, top, &mut word as *mut u64 as u64) == 0;
    say(&format!("{name}: its memory"), peeked);
}

fn both_ways() {
    let pid = tracee(|| exec("./xlibc.elf", &["xlibc.elf", "exec", "through"]));
    ptrace(SETOPTIONS, pid, 0, SYSGOOD | TRACEEXEC);
    follow(pid, true, "64 to 32");
    follow(pid, false, "32 to 64");
    say("both ways: end", trace::finish(pid) == Some(55));
}

/// Without `PTRACE_O_TRACEEXEC` the old way of attaching gets a SIGTRAP in the new program.
fn plain_trap() {
    let pid = tracee(|| exec("./xlibc.elf", &["xlibc.elf", "exec", "ids", "0"]));
    ptrace(CONT, pid, 0, 0);
    let trapped = wait(pid).1 >> 8 == SIGTRAP;
    say("64 to 32: SIGTRAP for an old tracer", trapped && trace::registers(pid).cs == 0x23);
    say("64 to 32: SIGTRAP end", trace::finish(pid) == Some(1));
}

/// A seized tracee without the option runs through.
fn seized() {
    let pid = child_waiting(|| exec("./xlibc.elf", &["xlibc.elf", "exec", "ids", "0"]));
    let attached = ptrace(SEIZE, pid, 0, 0) == 0;
    // SAFETY: a status word of our own; the signal lets the child go on
    unsafe { syscall(62, pid as c_long, 18 as c_long) };
    let mut status;
    let code = loop {
        let (who, got) = wait(pid);
        status = got;
        if who != pid || stopped(status) == 0 {
            break trace::exited(status);
        }
        if status >> 16 != 0 {
            ptrace(CONT, pid, 0, 0);
        } else {
            ptrace(CONT, pid, 0, stopped(status) as u64);
        }
    };
    say("64 to 32: seized runs through", attached && code == Some(1));
}

/// A child that has stopped itself.
fn child_waiting(body: impl FnOnce() -> c_int) -> c_int {
    // SAFETY: the child is a copy of this single threaded program and only runs `body`
    let pid = unsafe { fork() };
    if pid == 0 {
        // SAFETY: stops the child until the parent lets it go on
        unsafe { trace::raise(SIGSTOP) };
        let code = body();
        // SAFETY: ends the child at once
        unsafe { _exit(code) }
    }
    let mut status = 0;
    // SAFETY: a status word of our own; WUNTRACED
    unsafe { waitpid(pid, &mut status, 2) };
    pid
}

/// A second thread calls `execve`: the event comes under the process id and names the thread's old id.
fn second_thread() {
    let pid = tracee(|| from_thread("./xlibc.elf", &["xlibc.elf", "exec", "ids"]));
    ptrace(SETOPTIONS, pid, 0, TRACECLONE | TRACEEXEC);
    let mut thread = 0u64;
    let mut seen = false;
    ptrace(CONT, pid, 0, 0);
    for _ in 0..16 {
        let mut status = 0;
        // SAFETY: a status word of our own; any tracee
        let who = unsafe { syscall(61, -1 as c_long, &mut status as *mut c_int, ALL, 0usize) } as c_int;
        if who <= 0 {
            break;
        }
        if who == pid && status >> 16 == EVENT_CLONE {
            ptrace(GETEVENTMSG, pid, 0, &mut thread as *mut u64 as u64);
        }
        if status >> 16 == EVENT_EXEC {
            let mut message = 0u64;
            ptrace(GETEVENTMSG, who, 0, &mut message as *mut u64 as u64);
            seen = who == pid && message == thread && thread != pid as u64;
            break;
        }
        if stopped(status) != 0 {
            ptrace(CONT, who, 0, 0);
        }
    }
    say("a thread's exec event", seen);
    say("a thread's exec end", seen && trace::finish(pid) == Some(44));
}

/// A tracee that is killed while it lies in its exec event.
fn killed_there() {
    let pid = tracee(|| exec("./xlibc.elf", &["xlibc.elf", "exec", "ids", "0"]));
    ptrace(SETOPTIONS, pid, 0, TRACEEXEC);
    ptrace(CONT, pid, 0, 0);
    let there = exec_event(pid, pid);
    ptrace(trace::KILL, pid, 0, 0);
    let (who, status) = wait(pid);
    say("64 to 32: killed at the event", there && who == pid && status & 0x7F == 9);
}

pub fn run() {
    both_ways();
    plain_trap();
    seized();
    second_thread();
    killed_there();
}
