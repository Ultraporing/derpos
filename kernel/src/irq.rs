//! Device interrupts. Drivers get a vector (0x40 to 0x7F) for an MSI or MSI-X message, or later for an IOAPIC
//! line, and a handler that runs in interrupt context: it must be short, take no sleeping locks and only touch
//! atomics, device registers and `task::wake`. A thread that waits for a device calls `wait_for` instead of
//! spinning: it sleeps until the handler wakes it, or until a timer tick passes (the fallback when an interrupt
//! gets lost, and the only way before the scheduler runs).

mod isa;
pub use isa::route as route_isa;

use crate::task;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

pub const FIRST: u32 = 0x40;
pub const COUNT: usize = 64;
/// How long `wait_for` looks before it sleeps.
const SPIN_US: u64 = 50;

/// A handler gets the value it was registered with. It returns true if it made a thread runnable: the CPU then
/// looks for it at once instead of at the next timer tick.
pub type Handler = fn(u64) -> bool;

static HANDLERS: [AtomicUsize; COUNT] = [const { AtomicUsize::new(0) }; COUNT];
static DATA: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];
static COUNTS: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];
static NEXT: AtomicUsize = AtomicUsize::new(0);
static SPURIOUS: AtomicU64 = AtomicU64::new(0);

/// Reserves a vector for `handler`.
pub fn register(handler: Handler, data: u64) -> Option<u32> {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    if n >= COUNT {
        NEXT.store(COUNT, Ordering::Relaxed);
        return None;
    }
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
    COUNTS[n].fetch_add(1, Ordering::Relaxed);
    let handler: Handler = unsafe { core::mem::transmute(handler) };
    handler(DATA[n].load(Ordering::Relaxed))
}

pub fn handles(vector: u32) -> bool {
    (FIRST..FIRST + COUNT as u32).contains(&vector)
}

/// The usual handler: the registered value is a wait key.
pub fn wake_key(key: u64) -> bool {
    task::wake(key as usize);
    true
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

/// One line per vector in use, for the `irq` command.
pub fn report() -> alloc::vec::Vec<alloc::string::String> {
    let mut lines = alloc::vec::Vec::new();
    for n in 0..COUNT.min(NEXT.load(Ordering::Relaxed)) {
        lines.push(alloc::format!(
            "vector {:#04x}: {} interrupts",
            FIRST as usize + n,
            COUNTS[n].load(Ordering::Relaxed)
        ));
    }
    lines.push(alloc::format!("spurious: {}", SPURIOUS.load(Ordering::Relaxed)));
    lines
}
