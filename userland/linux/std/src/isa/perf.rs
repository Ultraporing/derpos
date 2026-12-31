//! `perf_event_open`: software counters, hardware breakpoints and their `SIGTRAP`, hardware counters where the
//! processor has them (RDPMC through the mapped page), and what is refused. Runs on Linux too where
//! `perf_event_paranoid` allows a program its own events.

use super::syscall;
use std::hint::black_box;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

const PERF_EVENT_OPEN: u64 = 298;
const EXCLUDE_KERNEL: u64 = 1 << 5 | 1 << 6;
const SIGTRAP_BIT: u64 = 1 << 37;
/// `remove_on_exec`, which Linux asks for with `sigtrap`.
const REMOVE_ON_EXEC: u64 = 1 << 36;

static WATCHED: AtomicU64 = AtomicU64::new(0);
static TRAPS: AtomicU32 = AtomicU32::new(0);
static CALLS: AtomicU32 = AtomicU32::new(0);

#[repr(C)]
struct Attr([u64; 16]);

fn attr(kind: u32, config: u64, bits: u64) -> Attr {
    let mut words = [0; 16];
    words[0] = u64::from(kind) | 128 << 32;
    words[1] = config;
    words[5] = bits;
    Attr(words)
}

fn breakpoint(kind: u64, address: u64, length: u64, bits: u64) -> Attr {
    let mut a = attr(5, 0, bits);
    a.0[6] = kind << 32;
    a.0[7] = address;
    a.0[8] = length;
    a
}

fn open(a: &Attr, thread: i64) -> i64 {
    let result: i64;
    // SAFETY: the attribute is 128 bytes, as it says
    unsafe {
        std::arch::asm!("syscall", inlateout("rax") PERF_EVENT_OPEN as i64 => result, in("rdi") a,
            in("rsi") thread, in("rdx") -1i64, in("r10") -1i64, in("r8") 0u64, out("rcx") _, out("r11") _)
    }
    result
}

fn count(fd: i64) -> u64 {
    let mut value = 0u64;
    let read = syscall(0, [fd as u64, &mut value as *mut u64 as u64, 8, 0]);
    if read == 8 { value } else { u64::MAX }
}

fn close(fd: i64) {
    syscall(3, [fd as u64, 0, 0, 0]);
}

fn touch() {
    WATCHED.store(black_box(1), Ordering::SeqCst);
}

#[inline(never)]
extern "C" fn counted() {
    CALLS.fetch_add(1, Ordering::SeqCst);
}

fn software() -> bool {
    let clock = open(&attr(1, 1, EXCLUDE_KERNEL), 0);
    let switches = open(&attr(1, 3, EXCLUDE_KERNEL), 0);
    let mut sum = 0u64;
    for i in 0..2_000_000u64 {
        sum = black_box(sum.wrapping_add(i));
    }
    std::thread::sleep(std::time::Duration::from_millis(20));
    let ok = clock >= 0 && switches >= 0 && count(clock) > 1000 && count(clock) != u64::MAX && count(switches) >= 1;
    // switched off it stands still
    syscall(16, [clock as u64, 0x2401, 0, 0]);
    let stopped = count(clock);
    black_box((0..1_000_000u64).map(black_box).sum::<u64>());
    let ok = ok && count(clock) == stopped;
    close(clock);
    close(switches);
    ok
}

fn watch() -> bool {
    let at = WATCHED.as_ptr() as u64;
    let data = open(&breakpoint(2, at, 8, EXCLUDE_KERNEL), 0);
    let code = open(&breakpoint(4, counted as *const () as u64, 8, EXCLUDE_KERNEL), 0);
    let mut ok = data >= 0 && code >= 0;
    touch();
    touch();
    counted();
    ok &= count(data) == 2 && count(code) == 1 && CALLS.load(Ordering::SeqCst) == 1;
    syscall(16, [data as u64, 0x2401, 0, 0]);
    touch();
    ok &= count(data) == 2;
    close(data);
    close(code);
    counted();
    ok && CALLS.load(Ordering::SeqCst) == 2
}

/// Another thread's write, watched from here.
fn other_thread() -> bool {
    let (ready, go) = (std::sync::mpsc::channel(), std::sync::mpsc::channel::<()>());
    let thread = std::thread::spawn(move || {
        let _ = ready.0.send(syscall(186, [0; 4]));
        let _ = go.1.recv();
        touch();
    });
    let tid = ready.1.recv().unwrap_or(0);
    let event = open(&breakpoint(2, WATCHED.as_ptr() as u64, 8, EXCLUDE_KERNEL), tid);
    let clock = open(&attr(1, 1, EXCLUDE_KERNEL), tid);
    let _ = go.0.send(());
    let joined = thread.join().is_ok();
    // the thread is gone, its count stays
    let ok = event >= 0 && joined && count(event) == 1 && clock >= 0 && count(clock) > 0;
    close(event);
    close(clock);
    ok
}

extern "C" fn trapped(_: i32, info: *const u64, _: *const u8) {
    // SAFETY: a siginfo_t: signal and errno, code, address, si_perf_data
    let (code, address, data) = unsafe { (*info.add(1) as u32, *info.add(2), *info.add(3)) };
    if code == 6 && address == WATCHED.as_ptr() as u64 && data == 0xFEED {
        TRAPS.fetch_add(1, Ordering::SeqCst);
    }
}

fn sigtrap() -> bool {
    #[repr(C)]
    struct Action {
        handler: usize,
        mask: [u64; 16],
        flags: i32,
        restorer: usize,
    }
    unsafe extern "C" {
        fn sigaction(signal: i32, new: *const Action, old: *mut Action) -> i32;
    }
    let action = Action { handler: trapped as *const () as usize, mask: [0; 16], flags: 4, restorer: 0 };
    // SAFETY: a handler for SIGTRAP with SA_SIGINFO
    unsafe { sigaction(5, &action, std::ptr::null_mut()) };
    let mut a = breakpoint(2, WATCHED.as_ptr() as u64, 8, EXCLUDE_KERNEL | SIGTRAP_BIT | REMOVE_ON_EXEC);
    a.0[2] = 1; // every hit
    a.0[15] = 0xFEED;
    let event = open(&a, 0);
    touch();
    let ok = event >= 0 && TRAPS.load(Ordering::SeqCst) == 1;
    close(event);
    ok
}

/// What the kernel switches the thread for itself (to save its registers) is no context switch of the program's.
fn own_switches() -> bool {
    let event = open(&attr(1, 3, EXCLUDE_KERNEL), 0);
    let before = count(event);
    (0..200).for_each(|_| {
        syscall(16, [event as u64, 0x2400, 0, 0]);
    });
    let ok = event >= 0 && count(event) - before < 100;
    close(event);
    ok
}

/// `execve` takes the event with `remove_on_exec` away from the thread; the other one goes on counting.
fn exec() -> bool {
    use std::os::unix::process::CommandExt;
    // the name it was started by, which the shell takes from the current folder
    let name = std::env::args().next().unwrap_or_default();
    let program = if name.contains('/') { name } else { format!("./{name}") };
    let mut command = std::process::Command::new(program);
    command.arg("perf-exec");
    // SAFETY: only system calls between fork and exec
    unsafe {
        command.pre_exec(|| {
            for (to, bits) in [(100, REMOVE_ON_EXEC), (101, 0)] {
                let event = open(&attr(1, 1, EXCLUDE_KERNEL | bits), 0);
                syscall(33, [event as u64, to, 0, 0]);
                close(event);
            }
            Ok(())
        });
    }
    command.status().is_ok_and(|status| status.success())
}

/// The program `exec` started: the events are descriptors 100 and 101.
pub fn after_exec() -> ! {
    let before = (count(100), count(101));
    black_box((0..3_000_000u64).map(black_box).sum::<u64>());
    let after = (count(100), count(101));
    let ok = before.0 != u64::MAX && after.0 == before.0 && after.1 > before.1;
    std::process::exit(i32::from(!ok))
}

/// Instructions retired: ENOENT without a performance monitoring unit, else they count, and RDPMC reads them.
fn hardware() -> (bool, bool) {
    let event = open(&attr(0, 1, EXCLUDE_KERNEL), 0);
    if event < 0 {
        return (event == -2, false);
    }
    black_box((0..100_000u64).map(black_box).sum::<u64>());
    let mut ok = count(event) > 100_000 && count(event) != u64::MAX;
    let page = syscall(9, [0, 4096, 1, 1]) as *const u8;
    // SAFETY: mmap of the event: the call takes the descriptor and offset from r8 and r9
    let page = unsafe {
        let at: i64;
        std::arch::asm!("syscall", inlateout("rax") 9i64 => at, in("rdi") 0u64, in("rsi") 4096u64, in("rdx") 1u64,
            in("r10") 1u64, in("r8") event, in("r9") 0u64, out("rcx") _, out("r11") _);
        if at > 0 { at as *const u8 } else { page }
    };
    // SAFETY: the metadata page
    let (capabilities, index) = unsafe { (page.add(40).cast::<u64>().read_volatile(), page.add(12).cast::<u32>()) };
    let user = capabilities & 4 != 0;
    if user {
        // SAFETY: the page says RDPMC is allowed, with the counter it names
        unsafe {
            let index = index.read_volatile();
            let low: u32;
            std::arch::asm!("rdpmc", in("ecx") index.wrapping_sub(1), out("eax") low, out("edx") _);
            ok &= index != 0 && low != 0;
        }
    }
    close(event);
    (ok, user)
}

fn refused() -> bool {
    let kernel = open(&attr(1, 1, 0), 0);
    let address = open(&breakpoint(2, 0xFFFF_8000_0000_0000, 8, EXCLUDE_KERNEL), 0);
    let mut long = attr(1, 1, EXCLUDE_KERNEL);
    long.0[0] = 1 | 100_000 << 32;
    let too_long = open(&long, 0);
    // SAFETY: the call refuses the address
    let nothing = syscall(PERF_EVENT_OPEN, [16, 0, u64::MAX, u64::MAX]);
    let stranger = open(&attr(1, 1, EXCLUDE_KERNEL), 999_999);
    let slots: Vec<i64> = (0..5).map(|_| open(&breakpoint(2, WATCHED.as_ptr() as u64, 8, EXCLUDE_KERNEL), 0)).collect();
    let full = slots[..4].iter().all(|&fd| fd >= 0) && slots[4] == -28;
    slots.iter().filter(|&&fd| fd >= 0).for_each(|&fd| close(fd));
    // a SIGTRAP needs remove_on_exec, which does not go with enable_on_exec
    let kept = open(&breakpoint(2, WATCHED.as_ptr() as u64, 8, EXCLUDE_KERNEL | SIGTRAP_BIT), 0);
    let both = open(&attr(1, 1, EXCLUDE_KERNEL | REMOVE_ON_EXEC | 1 << 12), 0);
    kept == -22
        && both == -22
        && kernel == -13
        && address == -22
        && too_long == -7
        && nothing == -14
        && stranger == -3
        && full
}

pub fn run() -> u32 {
    let (hardware, rdpmc) = hardware();
    let results = [
        ("software counters", software()),
        ("breakpoints count", watch()),
        ("breakpoint on another thread", other_thread()),
        ("breakpoint raises SIGTRAP", sigtrap()),
        ("hardware counter or none", hardware),
        ("perf refuses", refused()),
        ("own switches not counted", own_switches()),
        ("events removed on exec", exec()),
    ];
    println!("isa: perf rdpmc offered {rdpmc}");
    results.iter().for_each(|(name, ok)| println!("isa: {name} {ok}"));
    results.iter().filter(|r| !r.1).count() as u32
}
