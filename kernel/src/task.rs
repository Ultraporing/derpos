//! Preemptive kernel threads on all CPUs. Each CPU has its own run queue (`rq`) and switches in the order of a
//! multilevel feedback queue (`mlfq`); a woken thread stays on the CPU where it ran last unless an idle CPU can take
//! it, and idle CPUs steal from the busiest queue (`switch`). The target is built without SSE, so a thread's state
//! is just the register frame the interrupt stub pushes.

mod control;
mod cpuevents;
mod debug;
mod forced;
mod identity;
mod mlfq;
mod perf;
mod ring;
mod rq;
mod sample;
mod spawn;
mod stats;
mod switch;
mod thread;
mod user;
mod vector;
pub use vector::VectorState;
mod wait;

pub use control::{Control, control, control_of_tid, must_park};
pub use cpuevents::{
    close as close_cpu_event, group as cpu_group, open as open_cpu_event, read as read_cpu_event,
    set_enabled as set_cpu_enabled,
};
pub use forced::{FLAGS as SET_FLAGS, RIP as SET_RIP, RSP as SET_RSP, apply_forced};
pub use perf::{Event, Kind as EventKind, Spec, add_event, breakpoint_hits, count_fault, detach, on_exec, set_enabled};
pub use ring::{Ring, Wake};
pub use sample::KNOWN as SAMPLE_KNOWN;
pub use sample::{CALLCHAIN as SAMPLE_CALLCHAIN, READ as SAMPLE_READ};

/// PERF_COUNT_SW_*.
pub mod sw {
    pub const CPU_CLOCK: u64 = 0;
    pub const TASK_CLOCK: u64 = 1;
    pub const PAGE_FAULTS: u64 = 2;
    pub const CONTEXT_SWITCHES: u64 = 3;
    pub const MIGRATIONS: u64 = 4;
    pub const MINOR_FAULTS: u64 = 5;
}

/// The timer interrupted the running thread of process `pid` at `frame`: sampling events. Interrupts are off.
pub fn perf_timer(frame: &crate::cpu::Frame, pid: u32) {
    let cpu = current_cpu();
    let control = control::control(None);
    let at = sample::At { frame, pid, tid: current_tid(), cpu, address: 0 };
    perf::timer(cpu, control.as_deref(), &at, frame.cs & 3 == 3);
}

/// A breakpoint of `event` was hit by the running thread of process `pid`: a sample, if it has a buffer.
pub fn sample_hit(event: &Event, frame: &crate::cpu::Frame, pid: u32, address: u64) {
    let at = sample::At { frame, pid, tid: current_tid(), cpu: current_cpu(), address };
    sample::take(event, &at, event.period.load(core::sync::atomic::Ordering::Relaxed));
}
pub use spawn::{
    Handle, exit_user, reserve, reserve_tid, spawn, spawn_thread, spawn_thread32, spawn_user, spawn_user16,
    spawn_user32, spawn_win32, spawn_win64,
};
pub use stats::{Kind, ThreadInfo, cpu_ticks, steals, thread_list, threads, ticks_of};
pub use switch::{charge, switch};
pub use thread::new_stack;
pub use user::{
    blocked_signals, clear_tid, current_process, current_tid, fs_base, grant_dynamic_state, gs_base, permit_state,
    permitted_state, reset_vector_state, segments32, set_address_space, set_blocked_signals, set_clear_tid,
    set_fs_base, set_gs_base, set_selectors, set_tls, take_id, vector_state,
};
pub use wait::{cancel_wait, prepare_wait, prepare_wait_us, sleep, sleep_us, wait, wait_us, wake};

use crate::cpu;
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
pub use debug::{
    Watches, control_watches, selftest as debug_selftest, set_control_status, set_control_watches,
    take_status as take_debug_status, watches,
};
pub use identity::IdentityMap;
use rq::{HINTS, IDLE, RQ, count, set_count};
use spawn::{ALL, Ptr};
use thread::{State, Thread, first_frame};
pub use vector::{forget_x87_pointers, init_registers};

const STACK_SIZE: usize = 512 * 1024;
const GUARD: usize = 4096;
pub const MAX_CPUS: usize = 64;

type Job = Box<dyn FnOnce() + Send>;

static KERNEL_ROOT: AtomicU64 = AtomicU64::new(0);

/// The kernel's page tables.
pub fn kernel_root() -> u64 {
    KERNEL_ROOT.load(Ordering::Relaxed)
}

fn load_root(root: u64) {
    unsafe {
        let current: u64;
        core::arch::asm!("mov {}, cr3", out(reg) current);
        if current != root {
            core::arch::asm!("mov cr3, {}", in(reg) root);
        }
    }
}

/// Set once the scheduler runs; read often.
static RUNNING: AtomicBool = AtomicBool::new(false);

/// Wait keys that are not addresses: the desktop and the input thread, and a program waiting for window messages.
pub const DESKTOP_KEY: usize = usize::MAX;
pub const INPUT_KEY: usize = usize::MAX / 2;
pub fn message_key(process: u32) -> usize {
    usize::MAX - 1 - process as usize
}

/// A thread that exists from now on.
fn register(t: Thread) -> *mut Thread {
    let t = Box::leak(Box::new(t));
    let mut all = ALL.lock();
    t.id = all.len();
    let t: *mut Thread = t;
    all.push(Ptr(t));
    t
}

/// Makes `cpu` run `current`, with `idle` as what it runs when nothing else is ready. Interrupts must be off.
fn attach(cpu: usize, current: *mut Thread, idle: *mut Thread) {
    {
        let mut rq = RQ[cpu].0.lock();
        (rq.cpu, rq.current, rq.idle) = (cpu, current, idle);
    }
    HINTS[cpu].apic.store(cpu::apic_id(), Ordering::Relaxed);
    set_count(cpu + 1);
}

/// Turns the caller into the first thread, pinned to the boot CPU, which also
/// gets an idle thread. Interrupts must be off.
pub fn init() {
    let root: u64;
    unsafe { core::arch::asm!("mov {}, cr3", out(reg) root) }
    KERNEL_ROOT.store(root, Ordering::Relaxed);
    let stack = thread::new_stack();
    let mut idle = Thread::new(State::Ready, false, Some(0), true);
    idle.stack = stack;
    idle.frame = first_frame(stack, boot_idle as *const () as u64, 0);
    let main = register(Thread::new(State::Ready, true, Some(0), false));
    attach(0, main, register(idle));
    RUNNING.store(true, Ordering::Release);
}

extern "win64" fn boot_idle() -> ! {
    loop {
        crate::power::idle();
    }
}

/// Registers the calling CPU and turns the caller into its idle thread.
pub fn run_idle() -> ! {
    load_root(kernel_root()); // the start-up code brought it on the identity map
    {
        let cpu = count();
        let idle = register(Thread::new(State::Ready, true, Some(cpu), true));
        attach(cpu, idle, idle);
        IDLE.fetch_or(1 << cpu, Ordering::AcqRel);
    }
    cpu::sti();
    boot_idle()
}

/// Gives up the rest of the time slice. Does nothing with interrupts off, where
/// a spin lock may be held.
pub fn yield_now() {
    if cpu::interrupts_enabled() {
        unsafe { core::arch::asm!("int 0x81") }
    }
}

/// The switch of `yield_now` for a caller that keeps interrupts off (it parked itself and released what its waker
/// needs, with nothing in between); they are off again when it returns.
pub fn switch_parked() {
    // SAFETY: the yield vector, which does not depend on the interrupt flag
    unsafe { core::arch::asm!("int 0x81") }
}

/// Does the scheduler run? Before that, nothing can sleep.
pub fn running() -> bool {
    RUNNING.load(Ordering::Acquire)
}

/// (APIC id, context switches) of every running CPU.
pub fn cpus() -> Vec<(u32, u64)> {
    (0..count()).map(|i| (HINTS[i].apic.load(Ordering::Relaxed), HINTS[i].switches.load(Ordering::Relaxed))).collect()
}

/// How many CPUs run threads.
pub fn cpu_count() -> usize {
    count()
}

/// The APIC id of a running CPU.
pub fn apic_of(cpu: usize) -> u32 {
    HINTS[cpu].apic.load(Ordering::Relaxed)
}

/// Like `current_cpu` without a lock, for interrupt handlers and code with interrupts off.
pub fn this_cpu() -> usize {
    rq::this_cpu(count())
}

/// Index of the CPU running the caller (it may move right afterwards).
pub fn current_cpu() -> usize {
    rq::with_local(|_, cpu| cpu).unwrap_or(0)
}

/// The text console (0 to 5) the running thread belongs to: where its output goes and whose keys it reads. Takes
/// no lock, so that it works in the panic path.
pub fn console() -> u8 {
    if !running() {
        return 0; // early boot: no local APIC to ask yet, and only console 1
    }
    let was_on = cpu::interrupts_enabled();
    cpu::cli(); // the thread must not move to another CPU between the two reads
    let console = HINTS[rq::this_cpu(count())].console.load(Ordering::Relaxed);
    if was_on {
        cpu::sti();
    }
    console
}

/// Makes the running thread (and the threads it starts from now on) belong to `console`.
pub fn set_console(console: u8) {
    rq::with_local(|rq, cpu| {
        unsafe { (*rq.current).console = console };
        HINTS[cpu].console.store(console, Ordering::Relaxed);
    });
}
