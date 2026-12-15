//! Device interrupts. Drivers get a vector (0x40 to 0x7F) for an MSI or MSI-X message, or for an IOAPIC line, and a
//! handler that runs in interrupt context: it must be short, take no sleeping locks and only touch atomics, device
//! registers and `task::wake`. A thread that waits for a device calls `wait_for` (or `sleep_unless`) instead of
//! spinning: it sleeps until the handler wakes it, or until a timer tick passes (the fallback when an interrupt
//! gets lost, and the only way before the scheduler runs).
//!
//! A handler looks at its device's own status before it acts and says `NotMine` when the device has nothing
//! pending (a spurious message, or another device on a shared line): those are counted apart in `irq`.
//!
//! Interrupt storms: a broken or hostile device can raise interrupts that no handler claims, without end. When 99,900
//! of a vector's last 100,000 interrupts were not claimed, the vector is switched off: its handler is no longer
//! called, an IOAPIC line is masked, and the driver goes on with the timer tick fallback of `wait_for`. `irq` says so.

mod storm;

mod isa;
pub use isa::route as route_isa;

use crate::task;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

pub const FIRST: u32 = 0x40;
pub const COUNT: usize = 64;
/// How long `wait_for` looks before it sleeps.
const SPIN_US: u64 = 50;

/// What a handler did.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    /// It made a thread runnable: the CPU looks for it at once instead of at the next timer tick.
    Woke,
    /// It handled the device, nobody needs to run.
    Quiet,
    /// The device had nothing pending.
    NotMine,
}

/// A handler gets the value it was registered with.
pub type Handler = fn(u64) -> Claim;

static HANDLERS: [AtomicUsize; COUNT] = [const { AtomicUsize::new(0) }; COUNT];
static DATA: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];
static COUNTS: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];
static UNCLAIMED: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];
/// The source's name for `irq`: a `&'static str` taken apart.
static NAMES: [(AtomicUsize, AtomicUsize); COUNT] = [const { (AtomicUsize::new(0), AtomicUsize::new(0)) }; COUNT];
/// How to mask a vector's source in a storm (an IOAPIC input, an MSI-X entry, MSI mask bits): a `fn(u64)` and its value.
static MASKERS: [AtomicUsize; COUNT] = [const { AtomicUsize::new(0) }; COUNT];
static MASK_DATA: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];
static STORMS: [storm::Window; COUNT] = [const { storm::Window::new() }; COUNT];
static NEXT: AtomicUsize = AtomicUsize::new(0);
static SPURIOUS: AtomicU64 = AtomicU64::new(0);

/// Reserves a vector for `handler`; `name` says in `irq` where its interrupts come from.
pub fn register(name: &'static str, handler: Handler, data: u64) -> Option<u32> {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    if n >= COUNT {
        NEXT.store(COUNT, Ordering::Relaxed);
        return None;
    }
    NAMES[n].0.store(name.as_ptr() as usize, Ordering::Relaxed);
    NAMES[n].1.store(name.len(), Ordering::Relaxed);
    DATA[n].store(data, Ordering::Relaxed);
    HANDLERS[n].store(handler as usize, Ordering::Release);
    Some(FIRST + n as u32)
}

/// Called by the CPU's interrupt entry for vectors in range. True: look for runnable threads.
pub fn dispatch(vector: u32) -> bool {
    let n = (vector - FIRST) as usize;
    let handler = HANDLERS[n].load(Ordering::Acquire);
    if handler == 0 {
        SPURIOUS.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    if STORMS[n].off() {
        UNCLAIMED[n].fetch_add(1, Ordering::Relaxed);
        return false;
    }
    let handler: Handler = unsafe { core::mem::transmute(handler) };
    let claim = handler(DATA[n].load(Ordering::Relaxed));
    let counter = if claim == Claim::NotMine { &UNCLAIMED[n] } else { &COUNTS[n] };
    counter.fetch_add(1, Ordering::Relaxed);
    if STORMS[n].note(claim != Claim::NotMine) {
        let masker = MASKERS[n].load(Ordering::Acquire);
        if masker != 0 {
            // SAFETY: stored from a `fn(u64)` in `set_mask`
            let masker: fn(u64) = unsafe { core::mem::transmute(masker) };
            masker(MASK_DATA[n].load(Ordering::Relaxed));
        }
    }
    claim == Claim::Woke
}

/// Says how to mask the source of `vector` if it storms: `masker(data)` runs once, in interrupt context (short, no
/// sleeping locks). Without one, a storming vector only stops calling its handler.
pub fn set_mask(vector: u32, masker: fn(u64), data: u64) {
    let Some(n) = vector.checked_sub(FIRST).map(|n| n as usize).filter(|&n| n < COUNT) else {
        return;
    };
    MASK_DATA[n].store(data, Ordering::Relaxed);
    MASKERS[n].store(masker as usize, Ordering::Release);
}

pub fn handles(vector: u32) -> bool {
    (FIRST..FIRST + COUNT as u32).contains(&vector)
}

/// The usual handler: the registered value is a wait key.
pub fn wake_key(key: u64) -> Claim {
    task::wake(key as usize);
    Claim::Woke
}

/// Waits until `done()` is true, for at most `timeout_ms`. With an interrupt the thread sleeps on `key` (the value
/// the handler wakes); without a scheduler or with interrupts off it spins. Returns false on a timeout.
pub fn wait_for(key: usize, timeout_ms: u64, interrupt: bool, mut done: impl FnMut() -> bool) -> bool {
    let end = crate::cpu::Deadline::after_ms(timeout_ms);
    // a fast device answers within microseconds: looking for that long is cheaper than a sleep and a wake-up
    let spin_until = crate::cpu::rdtsc().saturating_add(crate::cpu::tsc_per_second() / 1_000_000 * SPIN_US);
    while crate::cpu::rdtsc() < spin_until {
        if done() {
            return true;
        }
        core::hint::spin_loop();
    }
    loop {
        if done() {
            return true;
        }
        if end.expired() {
            return false;
        }
        if interrupt && crate::cpu::interrupts_enabled() && task::running() {
            // look again after announcing the wait: an interrupt between the check above and the sleep would
            // otherwise be lost and cost a whole timer tick
            task::prepare_wait(key, 1);
            if done() {
                task::cancel_wait();
                return true;
            }
            task::yield_now();
        } else {
            core::hint::spin_loop();
        }
    }
}

/// Sleeps on `key` for at most `ticks` timer ticks, unless `arrived()` says that what the caller waits for is there
/// already. It is asked after the wait is announced, so a wake-up in between is not lost; it must not take locks.
pub fn sleep_unless(key: usize, ticks: u64, arrived: impl Fn() -> bool) {
    if !crate::cpu::interrupts_enabled() || !task::running() {
        task::sleep(ticks);
        return;
    }
    task::prepare_wait(key, ticks);
    if arrived() {
        task::cancel_wait();
    } else {
        task::yield_now();
    }
}

/// The name a vector was registered with.
fn name(n: usize) -> &'static str {
    let (at, len) = (NAMES[n].0.load(Ordering::Relaxed), NAMES[n].1.load(Ordering::Relaxed));
    if at == 0 {
        return "?";
    }
    // SAFETY: taken apart from a `&'static str` in `register`
    unsafe { core::str::from_utf8_unchecked(core::slice::from_raw_parts(at as *const u8, len)) }
}

/// One line per vector in use, for the `irq` command.
pub fn report() -> alloc::vec::Vec<alloc::string::String> {
    let mut lines = alloc::vec::Vec::new();
    for n in 0..COUNT.min(NEXT.load(Ordering::Relaxed)) {
        let count = COUNTS[n].load(Ordering::Relaxed);
        let mut line = alloc::format!("vector {:#04x} {}: {count} interrupts", FIRST as usize + n, name(n));
        let unclaimed = UNCLAIMED[n].load(Ordering::Relaxed);
        if unclaimed > 0 {
            line.push_str(&alloc::format!(", {unclaimed} not claimed"));
        }
        if STORMS[n].off() {
            line.push_str(", switched off after an interrupt storm (the driver polls)");
        }
        lines.push(line);
    }
    lines.push(alloc::format!("spurious: {}", SPURIOUS.load(Ordering::Relaxed)));
    lines
}

/// For `selftest`: the storm rule on a window of its own.
pub fn selftest() -> bool {
    storm::selftest()
}
