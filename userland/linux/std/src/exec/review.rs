//! Cases at the edges of `execve`: unreadable argument arrays, a tracer that is not the parent while a second thread
//! replaces the first, and attaching while the program changes its mode.

use super::*;
use crate::trace::{
    self, ALL, ATTACH, CONT, DETACH, GET_SYSCALL_INFO, INTERRUPT, SEIZE, SETOPTIONS, ptrace, stopped, tracee, wait,
};

const EFAULT: i32 = 14;
const TRACEFORK: u64 = 2;
const TRACECLONE: u64 = 8;
const TRACEEXEC: u64 = 0x10;

/// `execve` itself with the two arrays; the error number.
fn raw_exec(argv: usize, envp: usize) -> i32 {
    // SAFETY: the kernel is to refuse what it cannot read
    unsafe { syscall(59, c"./xlibc.elf".as_ptr(), argv, envp) };
    trace::errno()
}

fn bad_arrays() {
    let good = [c"xlibc.elf".as_ptr(), c"exec".as_ptr(), c"last".as_ptr(), std::ptr::null()];
    let good = good.as_ptr() as usize;
    say("an unreadable argument array is refused", raw_exec(8, 0) == EFAULT);
    say("an unreadable environment array is refused", raw_exec(good, 8) == EFAULT);
}

/// The tracer's grandchild execs from its second thread: nothing says that the first thread ended.
fn traced_grandchild() {
    let child = tracee(|| {
        // SAFETY: the grandchild is a copy of this single threaded program
        let grandchild = unsafe { fork() };
        if grandchild == 0 {
            std::process::exit(from_thread("./xlibc.elf", &["xlibc.elf", "exec", "ids"]));
        }
        let mut status = 0;
        // SAFETY: a status word of our own
        let who = unsafe { waitpid(grandchild, &mut status, 0) };
        if who == grandchild { status >> 8 & 0xFF } else { 1 }
    });
    ptrace(SETOPTIONS, child, 0, TRACEFORK | TRACECLONE | TRACEEXEC);
    ptrace(CONT, child, 0, 0);
    let (mut grandchild, mut execs, mut early, mut ends) = (0, 0, 0, Vec::new());
    for _ in 0..200 {
        let mut status = 0;
        // SAFETY: a status word of our own; any tracee
        let who = unsafe { syscall(61, -1 as c_long, &mut status as *mut c_int, ALL, 0usize) } as c_int;
        if who <= 0 {
            break;
        }
        if status >> 16 == 1 {
            let mut message = 0u64;
            ptrace(0x4201, who, 0, &mut message as *mut u64 as u64);
            grandchild = message as c_int;
        }
        if status >> 16 == 4 && who == grandchild {
            execs += 1;
        }
        if stopped(status) != 0 {
            let signal = stopped(status);
            let pass = if status >> 16 != 0 || signal == 5 || signal == 19 { 0 } else { signal };
            ptrace(CONT, who, 0, pass as u64);
        } else if who == grandchild {
            early += usize::from(execs == 0);
            ends.push(trace::exited(status));
        }
    }
    say("a replaced thread of a grandchild: one exec", grandchild > 0 && execs == 1);
    say("a replaced thread of a grandchild: no end before it", early == 0 && ends == [Some(44)]);
}

/// A thread attaches to its own process while another one execs: refused, and the `execve` goes on.
fn attach_to_itself() {
    let refused = (0..20).all(|_| {
        child(|| {
            let own = std::process::id() as c_int;
            std::thread::spawn(move || while ptrace(ATTACH, own, 0, 0) == -1 {});
            std::thread::sleep(std::time::Duration::from_millis(2));
            exec("./xlibc.elf", &["xlibc.elf", "exec", "ids", "0"])
        }) == 1
    });
    say("attaching to itself during an execve is refused", refused);
}

/// Is the stopped tracee's mode the same in its registers, its address and `PTRACE_GET_SYSCALL_INFO`?
fn consistent(pid: c_int) -> bool {
    let regs = trace::registers(pid);
    let mut info = [0u64; 11];
    ptrace(GET_SYSCALL_INFO, pid, size_of_val(&info) as u64, info.as_mut_ptr() as u64);
    let narrow = regs.cs == 0x23;
    let arch = if narrow { 0x4000_0003 } else { 0xC000_003E };
    (narrow || regs.cs == 0x33) && narrow == (regs.rip < 1 << 32) && (info[0] >> 32) as u32 == arch
}

/// Attaches again and again while the program changes between the two modes.
fn attach_while_changing() {
    let pid = child_running();
    let (mut attached, mut wrong, mut code) = (0, 0, None);
    for round in 0..4000 {
        let seize = round % 4 != 0;
        let request = if seize { SEIZE } else { ATTACH };
        if ptrace(request, pid, 0, 0) == 0 {
            if seize {
                ptrace(INTERRUPT, pid, 0, 0);
            }
            let (_, status) = wait(pid);
            if stopped(status) == 0 {
                code = trace::exited(status);
                break;
            }
            attached += 1;
            wrong += usize::from(!consistent(pid));
            ptrace(DETACH, pid, 0, 0);
        } else {
            let mut status = 0;
            // SAFETY: a status word of our own; WNOHANG
            if unsafe { waitpid(pid, &mut status, 1) } == pid && stopped(status) == 0 {
                code = trace::exited(status);
                break;
            }
        }
    }
    if code.is_none() {
        let mut status = 0;
        // SAFETY: a status word of our own
        unsafe { waitpid(pid, &mut status, 0) };
        code = trace::exited(status);
    }
    say("attaching while the mode changes: always one mode", attached > 0 && wrong == 0);
    say("attaching while the mode changes: end", code == Some(9));
}

/// A child that changes its mode sixty times.
fn child_running() -> c_int {
    // SAFETY: the child is a copy of this single threaded program
    let pid = unsafe { fork() };
    if pid == 0 {
        exec("./xlibc.elf", &["xlibc.elf", "exec", "loop", "60"]);
        // SAFETY: ends the child at once
        unsafe { _exit(1) }
    }
    pid
}

/// The 64 bit tracee of the 32 bit tracer: holds full registers over a stop, in which `rdx` is poked.
pub fn held() -> c_int {
    const PATTERN: u64 = 0x1122_3344_5566_7788;
    let (rdx, r12, r15): (u64, u64, u64);
    // SAFETY: `kill(own id, SIGSTOP)`; the registers named are read back
    unsafe {
        std::arch::asm!(
            "syscall",
            inlateout("rax") 62u64 => _,
            in("rdi") getpid() as u64,
            in("rsi") 19u64,
            inlateout("rdx") PATTERN => rdx,
            inlateout("r12") PATTERN => r12,
            inlateout("r15") PATTERN => r15,
            out("rcx") _,
            out("r11") _,
        );
    }
    // the stack, the code and the other registers are still whole, or this would not be reached
    if rdx == 0x55 && r12 == PATTERN && r15 == PATTERN { 0 } else { 3 }
}

pub fn run() {
    bad_arrays();
    traced_grandchild();
    attach_while_changing();
    attach_to_itself();
}
