//! Following forks, threads and `execve`, attaching to a running program, and the exit event.

use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

const TRACEFORK: u64 = 2;
const TRACECLONE: u64 = 8;
const TRACEEXEC: u64 = 0x10;
const TRACEEXIT: u64 = 0x40;
const EXITKILL: u64 = 0x10_0000;

fn message(pid: i32) -> u64 {
    let mut value = 0u64;
    ptrace(GETEVENTMSG, pid, 0, &mut value as *mut u64 as u64);
    value
}

/// Waits until everything that is traced has ended: (events seen as a bit set, exit codes added up).
fn drain(child: i32) -> (u32, i32) {
    let (mut events, mut codes) = (0, 0);
    loop {
        let (who, status) = wait(-1);
        if who <= 0 {
            return (events, codes);
        }
        if let Some(code) = exited(status) {
            codes += code;
            if who == child {
                return (events, codes);
            }
            continue;
        }
        events |= 1 << event(status);
        ptrace(CONT, who, 0, 0);
    }
}

fn following_fork() {
    let child = tracee(|| {
        // SAFETY: the grandchild only ends
        let grandchild = unsafe { fork() };
        if grandchild == 0 {
            // SAFETY: ends it at once
            unsafe { _exit(2) }
        }
        let (who, status) = wait(grandchild);
        (who == grandchild && exited(status) == Some(2)) as i32
    });
    ptrace(SETOPTIONS, child, 0, TRACEFORK | EXITKILL);
    ptrace(CONT, child, 0, 0);
    let (_, status) = wait(child);
    let grandchild = message(child) as i32;
    say("fork event", stopped(status) == SIGTRAP && event(status) == 1 && grandchild > 0 && grandchild != child);
    let (who, status) = wait(grandchild);
    say("forked child is traced and stopped", who == grandchild && stopped(status) == SIGSTOP);
    ptrace(CONT, grandchild, 0, 0);
    let (_, status) = wait(grandchild);
    let ended = exited(status) == Some(2);
    ptrace(CONT, child, 0, 0);
    let (_, codes) = drain(child);
    say("both ends reported", ended && codes == 1);
}

fn following_threads() {
    static DONE: AtomicU64 = AtomicU64::new(0);
    let child = tracee(|| {
        let thread = std::thread::spawn(|| DONE.store(1, Ordering::SeqCst));
        thread.join().ok();
        DONE.load(Ordering::SeqCst) as i32
    });
    ptrace(SETOPTIONS, child, 0, TRACECLONE | TRACEEXIT);
    ptrace(CONT, child, 0, 0);
    let (who, status) = wait(child);
    let thread = message(child) as i32;
    say("clone event", who == child && event(status) == 3 && thread > 0);
    let (who, status) = wait(thread);
    say("new thread is traced and stopped", who == thread && stopped(status) == SIGSTOP);
    let mut regs = Regs::default();
    let into = &mut regs as *mut Regs as u64;
    let first = ptrace(GETREGS, child, 0, into) == 0 && regs.rip != 0;
    say("registers of both threads", first && ptrace(GETREGS, thread, 0, into) == 0 && regs.rip != 0);
    ptrace(CONT, thread, 0, 0);
    ptrace(CONT, child, 0, 0);
    let (events, codes) = drain(child);
    say("exit event and thread end", events & 1 << 6 != 0 && codes == 1);
}

fn following_exec() {
    let child = tracee(|| {
        let program = std::env::args().next().unwrap_or_default();
        let program = std::ffi::CString::new(program).unwrap_or_default();
        let (kind, what) = (c"trace".as_ptr(), c"child".as_ptr());
        let arguments = [program.as_ptr(), kind, what, std::ptr::null()];
        // SAFETY: strings and a list ended by null, of our own; 59 is execve
        unsafe { syscall(59, program.as_ptr(), arguments.as_ptr(), [0usize].as_ptr()) };
        99
    });
    ptrace(SETOPTIONS, child, 0, TRACEEXEC);
    ptrace(CONT, child, 0, 0);
    let (_, status) = wait(child);
    say("exec event", stopped(status) == SIGTRAP && event(status) == 4 && message(child) == child as u64);
    ptrace(CONT, child, 0, 0);
    let (_, codes) = drain(child);
    say("the new program runs", codes == 23);
}

fn sleep_ms(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

fn attaching() {
    // SAFETY: the child only sleeps and reads its own counter
    let child = unsafe { fork() };
    if child == 0 {
        static STOP: AtomicU64 = AtomicU64::new(0);
        // at least a timer tick at a time: DerpOS cuts shorter sleeps to nothing
        for _ in 0..500 {
            sleep_ms(20);
            if STOP.load(Ordering::SeqCst) != 0 {
                break;
            }
        }
        // SAFETY: ends the child
        unsafe { _exit(3) }
    }
    sleep_ms(30);
    say("running tracee is not reachable", peek(child, 0x1000) == Err(-3));
    let attached = ptrace(ATTACH, child, 0, 0);
    let (who, status) = wait(child);
    say("attach stops", attached == 0 && who == child && stopped(status) == SIGSTOP);
    say("second attach refused", ptrace(ATTACH, child, 0, 0) == -1);
    say("detach", ptrace(DETACH, child, 0, 0) == 0 && peek(child, 0x1000) == Err(-3));
    let seized = ptrace(SEIZE, child, 0, 0);
    let interrupted = ptrace(INTERRUPT, child, 0, 0);
    let (who, status) = wait(child);
    say("seize and interrupt", seized == 0 && interrupted == 0 && who == child && event(status) == 128);
    ptrace(CONT, child, 0, 0);
    ptrace(INTERRUPT, child, 0, 0);
    wait(child);
    ptrace(KILL, child, 0, 0);
    let (who, status) = wait(child);
    say("kill ends a stopped tracee", who == child && status & 0x7F == SIGKILL);
}

pub fn run() {
    following_fork();
    following_threads();
    following_exec();
    attaching();
}
