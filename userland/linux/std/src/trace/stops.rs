//! Where tracing meets other things: a tracer that leaves at an awkward moment, calls that a stop or a signal
//! interrupted, `fork` of a program that is not dumpable, `waitid`, a program that has ended.

use super::*;
use std::ffi::c_long;

pub const PR_SET_DUMPABLE: c_long = 4;
const PR_SET_PTRACER: c_long = 0x5961_6D61;
const TRACEFORK: u64 = 2;
const SIGWINCH: i32 = 28;

/// The raw call: the result, or minus the error number.
pub fn raw(number: c_long, a: u64, b: u64, c: u64, d: u64) -> i64 {
    // SAFETY: the callers pass pointers of their own, or addresses that the kernel has to refuse
    let result = unsafe { syscall(number, a, b, c, d, 0u64, 0u64) };
    if result == -1 { -(errno() as i64) } else { result }
}

pub fn sleep_ms(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

/// Forks; the child runs `body` and ends with what it gives.
pub fn spawn(body: impl FnOnce() -> i32) -> i32 {
    // SAFETY: the child is a copy of this single threaded program and only runs `body`
    let child = unsafe { fork() };
    if child == 0 {
        let code = body();
        // SAFETY: ends the child at once
        unsafe { _exit(code) }
    }
    child
}

/// The exit code of `child`, waiting for it.
pub fn code_of(child: i32) -> Option<i32> {
    let (who, status) = wait(child);
    if who == child { exited(status) } else { None }
}

/// The reading and the writing end of a new pipe.
pub fn pipe() -> (u64, u64) {
    let mut ends = [0i32; 2];
    raw(293, ends.as_mut_ptr() as u64, 0, 0, 0);
    (ends[0] as u64, ends[1] as u64)
}

pub fn put(end: u64, byte: u8) {
    raw(1, end, &byte as *const u8 as u64, 1, 0);
}

/// Every byte until all writing ends are gone.
fn read_all(reading: u64, writing: u64) -> Vec<u8> {
    raw(3, writing, 0, 0, 0);
    let mut all = Vec::new();
    loop {
        let mut byte = 0u8;
        if raw(0, reading, &mut byte as *mut u8 as u64, 1, 0) != 1 {
            raw(3, reading, 0, 0, 0);
            all.sort_unstable();
            return all;
        }
        all.push(byte);
    }
}

fn nanosleep(ms: u64) -> i64 {
    let time = [ms / 1000, ms % 1000 * 1_000_000];
    raw(35, time.as_ptr() as u64, 0, 0, 0)
}

pub fn milliseconds() -> u64 {
    let mut time = [0u64; 2];
    raw(228, 1, time.as_mut_ptr() as u64, 0, 0);
    time[0] * 1000 + time[1] / 1_000_000
}

fn undumpable_is_inherited() {
    raw(157, PR_SET_DUMPABLE as u64, 0, 0, 0);
    let child = spawn(|| {
        sleep_ms(200);
        0
    });
    raw(157, PR_SET_DUMPABLE as u64, 1, 0, 0);
    // root on Linux may trace anything: asked without that right
    let asker = spawn(move || {
        unprivileged();
        (ptrace(ATTACH, child, 0, 0) == -1) as i32
    });
    say("fork keeps a program undumpable", code_of(asker) == Some(1));
    code_of(child);
}

/// Gives root up where there is another user (Linux); DerpOS keeps it and judges by what a program may do.
pub fn unprivileged() {
    raw(117, 65534, 65534, 65534, 0);
    raw(157, PR_SET_DUMPABLE as u64, 1, 0, 0);
}

/// A tracer ends right after `fork` in its tracee, before the new thread has stopped or while it does. With
/// `PTRACE_SEIZE`: what `PTRACE_TRACEME` inherits to the child is a `SIGSTOP`, which stops it on Linux.
fn tracer_leaves_at_fork() {
    let mut good = true;
    for round in 0..10 {
        let (reading, writing) = pipe();
        let tracer = spawn(|| {
            let child = spawn(|| {
                sleep_ms(20);
                let grandchild = spawn(|| {
                    put(writing, b'g');
                    0
                });
                put(writing, b'c');
                (grandchild <= 0) as i32
            });
            ptrace(SEIZE, child, 0, TRACEFORK);
            wait(child);
            if round % 2 == 1 {
                sleep_ms(2);
            }
            0
        });
        code_of(tracer);
        let got = read_all(reading, writing);
        good &= got == b"cg";
    }
    say("a tracer that leaves at fork leaves both running", good);
}

/// A tracer ends right after it attached. After `PTRACE_ATTACH` Linux may leave the program stopped (the `SIGSTOP`
/// is on its way); DerpOS takes that back. `SIGCONT` makes both the same here.
fn tracer_leaves_at_attach() {
    let mut good = true;
    for round in 0..10 {
        let child = spawn(|| {
            raw(157, PR_SET_PTRACER as u64, u64::MAX, 0, 0);
            sleep_ms(60);
            7
        });
        sleep_ms(5);
        let request = if round % 2 == 0 { SEIZE } else { ATTACH };
        let tracer = spawn(move || (ptrace(request, child, 0, 0) != 0) as i32);
        good &= code_of(tracer) == Some(0);
        if request == ATTACH {
            sleep_ms(5);
            raw(62, child as u64, 18, 0, 0);
        }
        good &= code_of(child) == Some(7);
    }
    say("a tracer that leaves at attach leaves it running", good);
}

fn tracer_leaves_at_a_call() {
    let (reading, writing) = pipe();
    let tracer = spawn(|| {
        let child = tracee(|| {
            put(writing, b'x');
            0
        });
        ptrace(SYSCALL, child, 0, 0);
        wait(child); // the entry of the write
        0
    });
    code_of(tracer);
    say("a call runs when the tracer leaves at its entry", read_all(reading, writing) == b"x");
}

/// A tracee waits in `read`; a signal stops it, and `change` edits its registers there. The exit code.
fn interrupted_read(change: fn(&mut Regs), then_write: bool) -> Option<i32> {
    let (reading, writing) = pipe();
    let child = tracee(|| {
        let mut byte = 0u8;
        let result = raw(0, reading, &mut byte as *mut u8 as u64, 1, 0);
        match result {
            77 => 77,
            1 => 1,
            // SAFETY: only asks
            other if other == unsafe { getpid() } as i64 => 39,
            _ => 100,
        }
    });
    ptrace(CONT, child, 0, 0);
    sleep_ms(30);
    raw(62, child as u64, SIGUSR1 as u64, 0, 0);
    let (_, status) = wait(child);
    let mut regs = registers(child);
    let at_read = stopped(status) == SIGUSR1 && regs.orig_rax == 0;
    change(&mut regs);
    set_registers(child, &regs);
    ptrace(CONT, child, 0, 0);
    if then_write {
        sleep_ms(30);
        put(writing, b'y');
    }
    let code = code_of(child).filter(|_| at_read);
    raw(3, reading, 0, 0, 0);
    raw(3, writing, 0, 0, 0);
    code
}

fn restarts() {
    say("a call taken away restarts", interrupted_read(|_| {}, true) == Some(1));
    let given = interrupted_read(|r| (r.rax, r.orig_rax) = (77, u64::MAX), false);
    say("the tracer's return value wins over the restart", given == Some(77));
    say("the tracer's call number is restarted", interrupted_read(|r| r.orig_rax = 39, false) == Some(39));
}

/// A tracee in a timed wait, while `disturb` does something to it: the wait is not cut short and not too long.
fn undisturbed(wait_for: fn() -> bool, disturb: fn(i32)) -> bool {
    let child = spawn(move || {
        raw(157, PR_SET_PTRACER as u64, u64::MAX, 0, 0);
        let before = milliseconds();
        let good = wait_for();
        let took = milliseconds() - before;
        (good && (290..3000).contains(&took)) as i32
    });
    sleep_ms(60);
    disturb(child);
    code_of(child) == Some(1)
}

fn sleeping() -> bool {
    nanosleep(300) == 0
}

fn waiting_on_a_futex() -> bool {
    let word = 0u32;
    let time = [0u64, 300_000_000];
    // FUTEX_WAIT: ends with ETIMEDOUT
    raw(202, &word as *const u32 as u64, 0, 0, time.as_ptr() as u64) == -110
}

fn polling() -> bool {
    raw(7, 0, 0, 300, 0) == 0
}

/// Attaches, lets the tracee pass an ignored signal, and detaches.
fn attach_and_signal(child: i32) {
    ptrace(ATTACH, child, 0, 0);
    wait(child);
    ptrace(CONT, child, 0, 0);
    sleep_ms(30);
    raw(62, child as u64, SIGWINCH as u64, 0, 0);
    let (_, status) = wait(child);
    let signal = stopped(status);
    ptrace(DETACH, child, 0, signal as u64);
}

fn waits_go_on() {
    say("nanosleep lasts through attach and an ignored signal", undisturbed(sleeping, attach_and_signal));
    say("a futex wait does too", undisturbed(waiting_on_a_futex, attach_and_signal));
    say("poll does too", undisturbed(polling, attach_and_signal));
}

fn short_sleeps() {
    let before = milliseconds();
    for _ in 0..200 {
        nanosleep(1);
    }
    let took = milliseconds() - before;
    say("short sleeps last as long as asked", (195..1500).contains(&took));
}

fn waitid_and_zombies() {
    let child = spawn(|| 5);
    sleep_ms(50);
    let mut info = [0u32; 32];
    // P_PID, WSTOPPED | WNOHANG
    let asked = raw(247, 1, child as u64, info.as_mut_ptr() as u64, 2 | 1);
    let zombie = ptrace(ATTACH, child, 0, 0);
    say("a program that has ended cannot be attached to", zombie == -1);
    say("waitid without WEXITED leaves an ended child", asked == -10 && info[4] == 0 && code_of(child) == Some(5));
}

pub fn run() {
    undumpable_is_inherited();
    tracer_leaves_at_fork();
    tracer_leaves_at_attach();
    tracer_leaves_at_a_call();
    restarts();
    waits_go_on();
    short_sleeps();
    waitid_and_zombies();
}
