//! The one processor of the Linux modules, and their threads. Linux is built for one processor without preemption, so
//! module code runs on one thread at a time: `CPU` is held around every call into it and given up only where Linux
//! would schedule (a sleep, a mutex, a completion). The threads themselves are the layer's (lx/emul/sched.c); here are
//! the lock and what it asks of DerpOS (`dk_*`, lx/derp.h).

use super::load::Symbols;
use crate::cpu;
use crate::task::{self, IdentityMap};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// A ticket lock that sleeps: whoever asked first runs next, so a thread that woke up gets its turn also while
/// another one calls into the modules again and again.
struct Cpu {
    next: AtomicU32,
    serving: AtomicU32,
    holder: AtomicU32, // the thread that has the turn, 0: none or not a thread yet
}

static CPU: Cpu = Cpu { next: AtomicU32::new(0), serving: AtomicU32::new(0), holder: AtomicU32::new(0) };

impl Cpu {
    fn key(&self) -> usize {
        &self.serving as *const AtomicU32 as usize
    }

    fn acquire(&self) {
        let ticket = self.next.fetch_add(1, Ordering::SeqCst);
        while self.serving.load(Ordering::SeqCst) != ticket {
            if cpu::interrupts_enabled() && task::running() {
                // announced before the next look, so that a release in between wakes this thread
                task::prepare_wait(self.key(), 1);
                if self.serving.load(Ordering::SeqCst) == ticket {
                    task::cancel_wait();
                } else {
                    task::yield_now();
                }
            } else {
                core::hint::spin_loop();
            }
        }
        self.holder.store(holder_id(), Ordering::Relaxed);
    }

    fn release(&self) {
        self.holder.store(0, Ordering::Relaxed);
        let serving = self.serving.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
        if self.next.load(Ordering::SeqCst) != serving {
            task::wake(self.key());
        }
    }

    fn contended(&self) -> bool {
        self.next.load(Ordering::SeqCst).wrapping_sub(self.serving.load(Ordering::SeqCst)) > 1
    }
}

fn holder_id() -> u32 {
    if task::running() { task::current_tid() } else { 0 }
}

/// Is the calling thread the modules' processor right now?
pub fn holds_processor() -> bool {
    task::running() && CPU.holder.load(Ordering::Relaxed) == task::current_tid()
}

/// The entry and exit of the emulation layer for threads of DerpOS (they differ for each loaded layer).
#[derive(Clone, Copy)]
pub struct Layer {
    enter: extern "sysv64" fn() -> u64,
    leave: extern "sysv64" fn(u64),
}

impl Layer {
    pub fn of(symbols: &Symbols) -> Result<Layer, &'static str> {
        let address = |name: &str| symbols.get(name).map(|&a| a as usize).ok_or("the emulation layer is incomplete");
        // SAFETY: lx/derp.h declares these functions with these signatures
        unsafe {
            Ok(Layer {
                enter: core::mem::transmute::<usize, extern "sysv64" fn() -> u64>(address("lx_enter")?),
                leave: core::mem::transmute::<usize, extern "sysv64" fn(u64)>(address("lx_leave")?),
            })
        }
    }

    /// `code`, but nothing to take if this thread is in the modules already (a call of theirs came back here): the
    /// call into them then runs as the caller they have.
    pub fn code_here(self) -> Option<Turn> {
        (!holds_processor()).then(|| self.code())
    }

    /// The turn to call into module code, on the identity map: its code runs there, and its pointers are physical.
    pub fn code(self) -> Turn {
        let map = IdentityMap::enter();
        CPU.acquire();
        Turn { layer: self, task: (self.enter)(), _map: map }
    }
}

pub struct Turn {
    layer: Layer,
    task: u64,
    _map: IdentityMap,
}

impl Drop for Turn {
    fn drop(&mut self) {
        (self.layer.leave)(self.task);
        CPU.release(); // before the map goes, which drops after this
    }
}

/// Gives the processor away and sleeps for `key` (0: for the time only) until `wake(key)`, at most `microseconds`.
/// Not at all if `done` is true once a wake-up would be seen.
fn sleep(key: usize, microseconds: u64, done: impl Fn() -> bool) {
    // the FPU holds a driver's values and interrupts are off: no other thread may run
    if super::hw::fpu_busy() {
        return;
    }
    let microseconds = microseconds.clamp(1, 3_600_000_000);
    let interrupts = cpu::interrupts_enabled();
    // parked and released in one: a switch in between would leave the thread asleep with the processor
    cpu::cli();
    if task::prepare_wait_us(key, microseconds) {
        if done() {
            task::cancel_wait();
        } else {
            CPU.release();
            task::switch_parked();
            if interrupts {
                cpu::sti();
            }
            CPU.acquire();
            return;
        }
    }
    if interrupts {
        cpu::sti();
    }
}

/// Runs DerpOS code that waits for a device without the processor, which a thread of the layer holds here. `wait` must
/// not call into module code, and the C caller puts `current` back (lx/emul/usb_lx.h).
pub fn released<R>(wait: impl FnOnce() -> R) -> R {
    CPU.release();
    let result = wait();
    CPU.acquire();
    result
}

/// The layer's keys are addresses on the identity map: kept apart from the kernel's own.
fn key(of: u64) -> usize {
    (of | 1 << 62) as usize
}

const IRQ_KEY: u64 = 1;

/// Interrupts of the modules' devices and work raised for the bottom halves.
static IRQS: AtomicU64 = AtomicU64::new(0);

/// An interrupt: also called from the handler itself.
pub fn interrupt() {
    IRQS.fetch_add(1, Ordering::SeqCst);
    task::wake(key(IRQ_KEY));
}

extern "sysv64" fn dk_thread(run: extern "sysv64" fn(u64), argument: u64) {
    task::spawn(move || {
        let _map = IdentityMap::enter();
        CPU.acquire();
        run(argument);
        CPU.release();
    });
}

extern "sysv64" fn dk_sleep(of: u64, microseconds: u64) {
    sleep(key(of), microseconds, || false);
}

extern "sysv64" fn dk_wake(of: u64) {
    task::wake(key(of));
}

extern "sysv64" fn dk_yield() {
    if CPU.contended() {
        CPU.release();
        CPU.acquire(); // behind those that waited
    }
}

extern "sysv64" fn dk_irq_count() -> u64 {
    IRQS.load(Ordering::SeqCst)
}

extern "sysv64" fn dk_irq_wait(seen: u64, microseconds: u64) {
    // work that keeps coming must not keep the processor from the others
    if IRQS.load(Ordering::SeqCst) != seen {
        dk_yield();
    } else {
        sleep(key(IRQ_KEY), microseconds, || IRQS.load(Ordering::SeqCst) != seen);
    }
}

extern "sysv64" fn dk_irq_raise() {
    interrupt();
}

extern "sysv64" fn dk_time_us() -> u64 {
    (cpu::rdtsc() as u128 * 1_000_000 / cpu::tsc_per_second().max(1) as u128) as u64
}

pub fn address(name: &str) -> Option<u64> {
    Some(match name {
        "dk_thread" => dk_thread as *const () as u64,
        "dk_sleep" => dk_sleep as *const () as u64,
        "dk_wake" => dk_wake as *const () as u64,
        "dk_yield" => dk_yield as *const () as u64,
        "dk_irq_count" => dk_irq_count as *const () as u64,
        "dk_irq_wait" => dk_irq_wait as *const () as u64,
        "dk_irq_raise" => dk_irq_raise as *const () as u64,
        "dk_time_us" => dk_time_us as *const () as u64,
        _ => return None,
    })
}
