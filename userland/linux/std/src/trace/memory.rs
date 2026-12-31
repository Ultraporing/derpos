//! Another program's memory without `ptrace` requests (`/proc/<pid>/mem`, `maps`, `process_vm_readv`), and job
//! control: `SIGSTOP` and `SIGCONT`, what the parent and a tracer see of them.

use super::stops::*;
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

const WNOHANG: u64 = 1;
const WUNTRACED: u64 = 2;
const WCONTINUED: u64 = 8;
const SIGCONT: i32 = 18;
const LISTEN: u64 = 0x4208;
const KERNEL: u64 = 0xFFFF_8000_0000_0000;

static VALUE: AtomicU64 = AtomicU64::new(0x1122_3344_5566_7788);

fn open(path: &str, flags: u64) -> i64 {
    let path = std::ffi::CString::new(path).unwrap_or_default();
    raw(2, path.as_ptr() as u64, flags, 0, 0)
}

/// `process_vm_readv` (310) or `writev` (311) of 8 bytes.
fn vm(number: i64, pid: i32, local: &mut u64, remote: u64) -> i64 {
    let local = [local as *mut u64 as u64, 8];
    let remote = [remote, 8];
    // SAFETY: the vectors are our own, the kernel checks the addresses in them
    let result = unsafe { syscall(number, pid as u64, local.as_ptr(), 1u64, remote.as_ptr(), 1u64, 0u64) };
    if result == -1 { -(errno() as i64) } else { result }
}

/// Does a line of `/proc/<pid>/maps` cover `address` with these rights?
fn mapped(pid: i32, address: u64, rights: &str) -> bool {
    let text = std::fs::read_to_string(format!("/proc/{pid}/maps")).unwrap_or_default();
    text.lines().any(|line| {
        let mut words = line.split_whitespace();
        let (Some(range), Some(shown)) = (words.next(), words.next()) else { return false };
        let Some((start, end)) = range.split_once('-') else { return false };
        let number = |text| u64::from_str_radix(text, 16).unwrap_or(0);
        (number(start)..number(end)).contains(&address) && shown.starts_with(rights)
    })
}

fn of_a_child() {
    let (reading, writing) = pipe();
    let child = spawn(|| {
        let mut byte = 0u8;
        raw(0, reading, &mut byte as *mut u8 as u64, 1, 0);
        (VALUE.load(Ordering::SeqCst) == 2) as i32
    });
    let address = &VALUE as *const AtomicU64 as u64;
    let file = open(&format!("/proc/{child}/mem"), 2);
    let mut word = 0u64;
    let at = &mut word as *mut u64 as u64;
    let read = file >= 0 && raw(17, file as u64, at, 8, address) == 8;
    say("/proc/pid/mem reads", read && word == 0x1122_3344_5566_7788);
    let new = 1u64;
    let written = raw(8, file as u64, address, 0, 0) == address as i64
        && raw(1, file as u64, &new as *const u64 as u64, 8, 0) == 8;
    say("/proc/pid/mem writes", written && raw(17, file as u64, at, 8, address) == 8 && word == 1);
    say("/proc/pid/mem has no kernel memory", raw(17, file as u64, at, 8, KERNEL) < 0);
    say("/proc/pid/maps lists it", mapped(child, address, "rw") && mapped(child, of_a_child as usize as u64, "r-x"));
    let read = vm(310, child, &mut word, address);
    say("process_vm_readv reads", read == 8 && word == 1);
    word = 2;
    say("process_vm_writev writes", vm(311, child, &mut word, address) == 8);
    let kernel = vm(310, child, &mut word, KERNEL) == -14 && vm(311, child, &mut word, KERNEL) == -14;
    // SAFETY: not an address of this program: the kernel has to refuse it
    let own = unsafe { syscall(310, child as u64, [KERNEL, 8].as_ptr(), 1u64, [address, 8].as_ptr(), 1u64, 0u64) };
    say("process_vm has no kernel memory", kernel && own == -1 && errno() == 14);
    say("process_vm of nobody refused", vm(310, 999_999, &mut word, address) == -3);
    put(writing, b'.');
    say("the child sees what was written", code_of(child) == Some(1));
    say("nothing is left of an ended program", raw(17, file as u64, at, 8, address) <= 0);
    raw(3, file as u64, 0, 0, 0);
    raw(3, reading, 0, 0, 0);
    raw(3, writing, 0, 0, 0);
}

/// Pages the program may not write or not touch: `process_vm_readv` and `writev` keep to that, `/proc/pid/mem`
/// does not.
fn rights_of_pages() {
    // SAFETY: two anonymous pages of this program's own, which it then writes to and takes rights from
    let pages = unsafe { syscall(9, 0u64, 8192u64, 3u64, 0x22u64, -1i64, 0u64) } as u64;
    // SAFETY: the pages are mapped and writable
    unsafe { (pages as *mut u64).write_volatile(5) };
    // SAFETY: as above
    unsafe { ((pages + 4096) as *mut u64).write_volatile(6) };
    raw(10, pages, 4096, 1, 0); // PROT_READ
    raw(10, pages + 4096, 4096, 0, 0); // PROT_NONE
    let child = spawn(|| {
        sleep_ms(300);
        0
    });
    let mut word = 9u64;
    let read_only = vm(311, child, &mut word, pages) == -14 && vm(310, child, &mut word, pages) == 8 && word == 5;
    say("process_vm_writev keeps to read-only", read_only);
    word = 9;
    let none = vm(310, child, &mut word, pages + 4096) == -14 && vm(311, child, &mut word, pages + 4096) == -14;
    say("process_vm keeps to no access", none && word == 9);
    // as its tracer: some Linux kernels force `mem` only for that one
    ptrace(ATTACH, child, 0, 0);
    wait(child);
    let file = open(&format!("/proc/{child}/mem"), 2);
    let at = &mut word as *mut u64 as u64;
    let forced = raw(17, file as u64, at, 8, pages + 4096) == 8 && word == 6;
    let written = raw(18, file as u64, at, 8, pages) == 8 && raw(17, file as u64, at, 8, pages) == 8;
    say("/proc/pid/mem does not", forced && written && word == 6);
    raw(3, file as u64, 0, 0, 0);
    raw(62, child as u64, SIGKILL as u64, 0, 0);
    code_of(child);
}

/// A descriptor of `/proc/<pid>/mem` does not follow the program into the one `execve` starts.
fn across_execve() {
    let (reading, writing) = pipe();
    let child = spawn(|| {
        let mut byte = 0u8;
        raw(0, reading, &mut byte as *mut u8 as u64, 1, 0);
        let program = std::env::args().next().unwrap_or_default();
        let program = std::ffi::CString::new(program).unwrap_or_default();
        let arguments = [program.as_ptr(), c"sleep".as_ptr(), c"1".as_ptr(), std::ptr::null()];
        // SAFETY: strings and a list ended by null, of our own; 59 is execve
        unsafe { syscall(59, program.as_ptr(), arguments.as_ptr(), [0usize].as_ptr()) };
        99
    });
    let address = &VALUE as *const AtomicU64 as u64;
    let file = open(&format!("/proc/{child}/mem"), 2);
    let mut word = 0u64;
    let at = &mut word as *mut u64 as u64;
    let before = raw(17, file as u64, at, 8, address) == 8;
    put(writing, b'.');
    sleep_ms(300);
    let after = raw(17, file as u64, at, 8, address) == 0 && raw(18, file as u64, at, 8, address) == 0;
    say("/proc/pid/mem does not follow execve", before && after);
    raw(62, child as u64, SIGKILL as u64, 0, 0);
    code_of(child);
    raw(3, file as u64, 0, 0, 0);
    raw(3, reading, 0, 0, 0);
    raw(3, writing, 0, 0, 0);
}

fn of_a_stranger() {
    let target = spawn(|| {
        raw(157, PR_SET_DUMPABLE as u64, 0, 0, 0);
        sleep_ms(300);
        0
    });
    sleep_ms(50);
    let asker = spawn(move || {
        unprivileged();
        let address = &VALUE as *const AtomicU64 as u64;
        let mut word = 0u64;
        let file = open(&format!("/proc/{target}/mem"), 2);
        let maps = open(&format!("/proc/{target}/maps"), 0);
        let readv = vm(310, target, &mut word, address);
        let writev = vm(311, target, &mut word, address);
        (file == -13 && maps == -13 && readv == -1 && writev == -1 && word == 0) as i32
    });
    say("memory of a program out of reach refused", code_of(asker) == Some(1));
    code_of(target);
}

/// `wait4` with these options: who and which status.
fn wait_with(pid: i32, options: u64) -> (i64, i32) {
    let mut status = 0i32;
    let who = raw(61, pid as u64, &mut status as *mut i32 as u64, options, 0);
    (who, status)
}

/// A child that writes a byte every few milliseconds until it is killed; the reading end, not blocking.
fn ticking() -> (i32, u64) {
    let (reading, writing) = pipe();
    let child = spawn(|| {
        loop {
            put(writing, b'.');
            sleep_ms(10);
        }
    });
    raw(3, writing, 0, 0, 0);
    raw(72, reading, 4, 0o4000, 0); // F_SETFL, O_NONBLOCK
    (child, reading)
}

fn ticks_in(reading: u64, ms: u64) -> usize {
    let mut bytes = [0u8; 4096];
    let take = |bytes: &mut [u8; 4096]| raw(0, reading, bytes.as_mut_ptr() as u64, 4096, 0).max(0) as usize;
    take(&mut bytes);
    sleep_ms(ms);
    take(&mut bytes)
}

fn stop_and_go() {
    let (child, reading) = ticking();
    sleep_ms(50);
    raw(62, child as u64, SIGSTOP as u64, 0, 0);
    let (who, status) = wait_with(child, WUNTRACED);
    say("the parent sees the stop", who == child as i64 && stopped(status) == SIGSTOP);
    say("a stopped program stands still", ticks_in(reading, 100) == 0);
    say("a stop is told once", wait_with(child, WUNTRACED | WNOHANG).0 == 0);
    raw(62, child as u64, SIGCONT as u64, 0, 0);
    let (who, status) = wait_with(child, WCONTINUED);
    say("the parent sees it go on", who == child as i64 && status == 0xFFFF);
    say("it goes on", ticks_in(reading, 100) > 0);
    raw(62, child as u64, SIGSTOP as u64, 0, 0);
    wait_with(child, WUNTRACED);
    raw(62, child as u64, SIGKILL as u64, 0, 0);
    let (who, status) = wait_with(child, 0);
    say("kill ends a stopped program", who == child as i64 && status == SIGKILL);
    raw(3, reading, 0, 0, 0);
}

fn traced_stop_and_go(seize: bool) {
    let (child, reading) = ticking();
    sleep_ms(30);
    if seize {
        ptrace(SEIZE, child, 0, 0);
    } else {
        ptrace(ATTACH, child, 0, 0);
        wait(child);
        ptrace(CONT, child, 0, 0);
    }
    raw(62, child as u64, SIGSTOP as u64, 0, 0);
    let (_, status) = wait(child);
    let delivery = stopped(status) == SIGSTOP && event(status) == 0;
    ptrace(CONT, child, 0, SIGSTOP as u64);
    let (_, status) = wait(child);
    let mut info = [0i32; 32];
    let told = ptrace(GETSIGINFO, child, 0, info.as_mut_ptr() as u64);
    if seize {
        say("group stop of a seized tracee", delivery && stopped(status) == SIGSTOP && event(status) == 128);
        let listening = ptrace(LISTEN, child, 0, 0) == 0 && ticks_in(reading, 80) == 0;
        say("listen leaves it stopped", listening && wait_with(child, WNOHANG | ALL as u64).0 == 0);
        raw(62, child as u64, SIGCONT as u64, 0, 0);
        let (_, status) = wait(child);
        say("listen reports SIGCONT", stopped(status) == SIGTRAP && event(status) == 128);
        ptrace(CONT, child, 0, 0);
        let (_, status) = wait(child);
        say("then SIGCONT is delivered", stopped(status) == SIGCONT);
    } else {
        say("group stop of an attached tracee", delivery && stopped(status) == SIGSTOP && told == -22);
    }
    ptrace(CONT, child, 0, 0);
    say("the tracee goes on", ticks_in(reading, 80) > 0);
    raw(62, child as u64, SIGKILL as u64, 0, 0);
    loop {
        let (who, status) = wait(child);
        if who != child || stopped(status) == 0 {
            break;
        }
        ptrace(CONT, child, 0, 0);
    }
    raw(3, reading, 0, 0, 0);
}

/// What a debugger reads under `/proc` besides memory, by a thread's path too.
fn what_a_debugger_reads() {
    let own = unsafe { getpid() };
    let auxv = std::fs::read(format!("/proc/{own}/task/{own}/auxv")).unwrap_or_default();
    let word = |at: &[u8]| u64::from_le_bytes(at.try_into().unwrap_or_default());
    let entries: Vec<u64> = auxv.chunks_exact(16).map(|pair| word(&pair[..8])).collect();
    let startup = std::fs::read("/proc/self/auxv").unwrap_or_default();
    let ids = startup.chunks_exact(16).filter(|pair| (11..=14).contains(&word(&pair[..8]))).count();
    say("auxv of a program", entries.contains(&9) && entries.contains(&3) && ids == 4);
    let status = std::fs::read_to_string(format!("/proc/{own}/task/{own}/status")).unwrap_or_default();
    let listed = std::path::Path::new(&format!("/proc/{own}/task/{own}")).is_dir();
    say("/proc/pid/task lists the threads", listed && status.contains("TracerPid:\t0"));
}

pub fn run() {
    what_a_debugger_reads();
    of_a_child();
    rights_of_pages();
    across_execve();
    of_a_stranger();
    stop_and_go();
    traced_stop_and_go(true);
    traced_stop_and_go(false);
}
