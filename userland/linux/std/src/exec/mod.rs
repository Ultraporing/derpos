//! `hello-std exec`: `execve` between 64 and 32 bit programs (`xlibc.elf` in the same folder), also from a thread
//! that is not the first one and under `ptrace`. Every line says `true` on Linux too.

mod hostile;
mod review;
mod trace;

use std::ffi::{CString, c_char, c_int, c_long};

const O_CLOEXEC: c_int = 0o2000000;
const SIGHUP: c_int = 1;
const SIGUSR1: c_int = 10;
const SIGUSR2: c_int = 12;

unsafe extern "C" {
    fn syscall(number: c_long, ...) -> c_long;
    fn fork() -> c_int;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn read(descriptor: c_int, buffer: *mut u8, count: usize) -> isize;
    fn signal(number: c_int, handler: usize) -> usize;
    fn sigaction(number: c_int, new: *const u64, old: *mut [u64; 32]) -> c_int;
    fn sigprocmask(how: c_int, new: *const [u64; 16], old: *mut [u64; 16]) -> c_int;
    fn waitpid(pid: c_int, status: *mut c_int, options: c_int) -> c_int;
    fn execv(path: *const c_char, argv: *const *const c_char) -> c_int;
    fn getpid() -> c_int;
    fn _exit(code: c_int) -> !;
}

fn say(name: &str, good: bool) {
    println!("exec: {name} {good}");
}

fn gettid() -> c_int {
    // SAFETY: no arguments
    unsafe { syscall(186) as c_int }
}

/// Runs `program` with `args` in this process; returns only if that failed, with the error number.
fn exec(program: &str, args: &[&str]) -> i32 {
    let program = CString::new(program).unwrap();
    let args: Vec<CString> = args.iter().map(|&a| CString::new(a).unwrap()).collect();
    let mut argv: Vec<*const c_char> = args.iter().map(|a| a.as_ptr()).collect();
    argv.push(std::ptr::null());
    // SAFETY: NUL terminated strings and a null terminated array
    unsafe { execv(program.as_ptr(), argv.as_ptr()) };
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

/// Runs `body` in a child; the exit code, or minus the signal that ended it.
fn child(body: impl FnOnce() -> c_int) -> c_int {
    // SAFETY: the child is a copy of this single threaded program and only runs `body`
    let pid = unsafe { fork() };
    if pid == 0 {
        let code = body();
        // SAFETY: ends the child at once
        unsafe { _exit(code) }
    }
    let mut status = 0;
    // SAFETY: a status word of our own
    let who = unsafe { waitpid(pid, &mut status, 0) };
    match status & 0x7F {
        _ if who != pid => -999,
        0 => status >> 8 & 0xFF,
        signal => -signal,
    }
}

/// What a program leaves to the one it becomes: an ignored and a caught signal, a blocked one, a descriptor that
/// stays and one that closes.
fn leave_behind() -> [String; 3] {
    // SAFETY: plain calls; the handler's address is never run
    let (kept, closed) = unsafe {
        signal(SIGUSR1, never as *const () as usize);
        signal(SIGUSR2, 1);
        let mut blocked = [0u64; 16];
        blocked[0] = 1 << (SIGHUP - 1);
        sigprocmask(0, &blocked, std::ptr::null_mut());
        (open(c"musl.elf".as_ptr(), 0), open(c"musl.elf".as_ptr(), O_CLOEXEC))
    };
    [kept.to_string(), closed.to_string(), std::process::id().to_string()]
}

extern "C" fn never(_: c_int) {}

/// The 64 bit program that a 32 bit one became: what it was left.
fn back(args: &[String]) -> i32 {
    let number = |i: usize| args.get(i).and_then(|a| a.parse::<c_int>().ok()).unwrap_or(-1);
    let (kept, closed, pid) = (number(0), number(1), number(2));
    let mut magic = [0u8; 4];
    let mut old = [[0u64; 32]; 2];
    let mut blocked = [0u64; 16];
    let mut fs = 0u64;
    // SAFETY: buffers of our own with the sizes the calls take
    unsafe {
        sigaction(SIGUSR1, std::ptr::null(), &mut old[0]);
        sigaction(SIGUSR2, std::ptr::null(), &mut old[1]);
        sigprocmask(0, std::ptr::null(), &mut blocked);
        syscall(158, 0x1003 as c_long, &mut fs as *mut u64);
        say("32 to 64: same process", getpid() == pid && gettid() == pid);
        syscall(8, kept as c_long, 0 as c_long, 0 as c_long);
        say("32 to 64: descriptors", read(kept, magic.as_mut_ptr(), 4) == 4 && &magic == b"\x7fELF");
        say("32 to 64: close on exec", read(closed, magic.as_mut_ptr(), 4) == -1);
    }
    say("32 to 64: signals", old[0][0] == 0 && old[1][0] == 1 && blocked[0] & 1 != 0);
    say("32 to 64: environment", std::env::var("MARK").is_ok_and(|v| v == "32"));
    let worker = std::thread::spawn(|| std::process::id()).join();
    say("32 to 64: threads and storage", fs != 0 && worker.is_ok_and(|id| id as c_int == pid));
    33
}

/// Becomes the other program `left` times, with threads that each `execve` has to end; 9 at the end.
fn ping_pong(args: &[String]) -> i32 {
    let left: u32 = args.first().and_then(|a| a.parse().ok()).unwrap_or(0);
    if left == 0 {
        return 9;
    }
    for _ in 0..3 {
        std::thread::spawn(|| std::thread::sleep(std::time::Duration::from_secs(30)));
    }
    exec("./xlibc.elf", &["xlibc.elf", "exec", "loop", &(left - 1).to_string()])
}

/// `execve` from a second thread: the program goes on under the process id.
fn from_thread(program: &'static str, args: &'static [&'static str]) -> i32 {
    let pid = std::process::id().to_string();
    let thread = std::thread::spawn(move || {
        let mut all = args.to_vec();
        all.push(&pid);
        exec(program, &all)
    });
    // only reached if the call failed
    thread.join().unwrap_or(100)
}

/// Six threads call `execve` at once: one wins, the program it brings runs once.
fn many_threads(pid: c_int) -> c_int {
    let pid = pid.to_string();
    let go = std::sync::Arc::new(std::sync::Barrier::new(6));
    let threads: Vec<_> = (0..6)
        .map(|n| {
            let (go, pid) = (go.clone(), pid.clone());
            std::thread::spawn(move || {
                go.wait();
                let program = if n % 2 == 0 { "./musl.elf" } else { "./xlibc.elf" };
                exec(program, &[program, "exec", "ids", &pid])
            })
        })
        .collect();
    // only reached if every call failed
    threads.into_iter().for_each(|t| drop(t.join()));
    101
}

fn drive() {
    let code = child(|| {
        let [kept, closed, pid] = leave_behind();
        // SAFETY: this child has one thread
        unsafe { std::env::set_var("SENT", "64") };
        exec("./xlibc.elf", &["xlibc.elf", "exec", "report", &kept, &closed, &pid])
    });
    say("64 to 32 and back", code == 33);
    let code = child(|| exec("./xlibc.elf", &["xlibc.elf", "exec", "loop", "40"]));
    say("forty changes with threads", code == 9);
    let code = child(|| from_thread("./musl.elf", &["musl.elf", "exec", "ids"]));
    say("a second thread execs 64 bit", code == 44);
    let code = child(|| from_thread("./xlibc.elf", &["xlibc.elf", "exec", "ids"]));
    say("a second thread execs 32 bit", code == 44);
    let raced = (0..10).all(|_| child(|| many_threads(std::process::id() as c_int)) == 44);
    say("threads that exec at once", raced);
    hostile::run();
    trace::run();
    review::run();
    println!("exec: done");
}

pub fn run(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("back") => back(&args[1..]),
        Some("loop") => ping_pong(&args[1..]),
        Some("ids") => {
            let pid = args.get(1).and_then(|a| a.parse::<c_int>().ok());
            // SAFETY: no arguments
            let own = unsafe { getpid() };
            if pid == Some(own) && gettid() == own { 44 } else { 1 }
        }
        Some("last") => 55,
        Some("held") => review::held(),
        None => {
            drive();
            0
        }
        Some(_) => 2,
    }
}
