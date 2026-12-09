//! Preemptive kernel threads on all CPUs. One run queue; each CPU's timer (or
//! `yield_now`) switches, in the order of a multilevel feedback queue (`mlfq`). The target is built without SSE, so a
//! thread's state is just the register frame the interrupt stub pushes.

mod mlfq;

use crate::cpu::{self, Frame};
use crate::paging;
use crate::sync::Lock;
use alloc::alloc::{Layout, alloc_zeroed};
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

const STACK_SIZE: usize = 512 * 1024;
const GUARD: usize = 4096;
pub const MAX_CPUS: usize = 64;

type Job = Box<dyn FnOnce() + Send>;

#[derive(Clone, Copy, PartialEq)]
enum State {
    Ready, // runnable or running
    Sleeping(u64),
    Done,
}

struct Thread {
    frame: usize, // saved frame while not running
    state: State,
    /// Set while a CPU uses the stack. Cleared by the interrupt stub only after
    /// it has left that stack, so no other CPU can resume the thread too early.
    on_cpu: Box<AtomicU8>,
    pin: Option<usize>,
    idle: bool,
    stack: usize, // top; 0 for stacks that were not allocated here
    user: Option<Box<User>>,
    key: usize,     // what it sleeps for (see `wait`); 0: only the time
    until_tsc: u64, // sub-tick sleep: wake-up time in TSC counts, 0 for none
    priority: mlfq::Priority,
    /// Timer ticks this thread was running when they came (its CPU time in units of 10 ms).
    ticks: u64,
}

/// What a user mode thread has in addition.
/// The saved vector registers of a thread: an XSAVE area, or the 512 bytes of FXSAVE.
struct VectorState {
    area: *mut u8,
    layout: Layout,
}

unsafe impl Send for VectorState {}

impl VectorState {
    fn new() -> VectorState {
        let layout = Layout::from_size_align(cpu::xsave_size().max(512), 64).unwrap();
        let area = unsafe { alloc_zeroed(layout) };
        assert!(!area.is_null(), "out of memory");
        unsafe {
            // x87 control word and MXCSR with all exceptions masked; XSTATE_BV stays 0
            (area as *mut u16).write(0x037F);
            (area.add(24) as *mut u32).write(0x1F80);
        }
        VectorState { area, layout }
    }

    fn save(&mut self) {
        let mask = cpu::xsave_mask();
        unsafe {
            if mask != 0 {
                core::arch::asm!("xsave64 [{}]", in(reg) self.area, in("eax") mask as u32, in("edx") (mask >> 32) as u32);
            } else {
                core::arch::asm!("fxsave64 [{}]", in(reg) self.area);
            }
        }
    }

    fn restore(&self) {
        let mask = cpu::xsave_mask();
        unsafe {
            if mask != 0 {
                core::arch::asm!("xrstor64 [{}]", in(reg) self.area, in("eax") mask as u32, in("edx") (mask >> 32) as u32);
            } else {
                core::arch::asm!("fxrstor64 [{}]", in(reg) self.area);
            }
        }
    }
}

impl Drop for VectorState {
    fn drop(&mut self) {
        unsafe { alloc::alloc::dealloc(self.area, self.layout) }
    }
}

struct User {
    fpu: VectorState,
    root: u64, // page tables
    fs_base: u64,
    gs_base: u64, // a Windows program's TEB
    process: usize,
    done: Arc<AtomicBool>,
    tid: u32,
    clear_tid: u64, // written with 0 (and woken) when the thread ends
}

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

struct Scheduler {
    threads: Vec<Thread>,
    current: [usize; MAX_CPUS],
    idle: [usize; MAX_CPUS],
    apic_ids: [u32; MAX_CPUS],
    switches: [u64; MAX_CPUS],
    cpus: usize, // 0 until `init`
    lifted: u64, // the tick of the last priority lift
}

static SCHEDULER: Lock<Scheduler> = Lock::new(Scheduler {
    threads: Vec::new(),
    current: [0; MAX_CPUS],
    idle: [0; MAX_CPUS],
    apic_ids: [0; MAX_CPUS],
    switches: [0; MAX_CPUS],
    cpus: 0,
    lifted: 0,
});

/// Set once the scheduler runs; read often, so not behind its lock.
static RUNNING: AtomicBool = AtomicBool::new(false);

/// Wait keys that are not addresses: the desktop and the input thread, and a program waiting for window messages.
pub const DESKTOP_KEY: usize = usize::MAX;
pub const INPUT_KEY: usize = usize::MAX / 2;
pub fn message_key(process: u32) -> usize {
    usize::MAX - 1 - process as usize
}

static SLEEP_CLOCK: AtomicU64 = AtomicU64::new(0);

/// A stack above an unmapped guard page; returns its top. Never freed.
pub fn new_stack() -> usize {
    let layout = Layout::from_size_align(GUARD + STACK_SIZE, GUARD).unwrap();
    let stack = unsafe { alloc_zeroed(layout) };
    assert!(!stack.is_null(), "out of memory for a thread stack");
    paging::unmap_page(stack as u64);
    stack as usize + GUARD + STACK_SIZE
}

/// A frame at the top of `stack` that enters `entry(argument)`.
fn first_frame(stack: usize, entry: u64, argument: u64) -> usize {
    let frame = (stack - 256) as *mut Frame;
    // 8 mod 16 with 32 bytes of shadow space, as after a call
    unsafe { frame.write(Frame::new(entry, (stack - 40) as u64, argument)) }
    frame as usize
}

fn thread(state: State, running: bool, pin: Option<usize>, idle: bool) -> Thread {
    Thread {
        frame: 0,
        state,
        on_cpu: Box::new(AtomicU8::new(running as u8)),
        pin,
        idle,
        stack: 0,
        user: None,
        key: 0,
        priority: Default::default(),
        ticks: 0,
        until_tsc: 0,
    }
}

/// Turns the caller into the first thread, pinned to the boot CPU, which also
/// gets an idle thread. Interrupts must be off.
pub fn init() {
    let root: u64;
    unsafe { core::arch::asm!("mov {}, cr3", out(reg) root) }
    KERNEL_ROOT.store(root, Ordering::Relaxed);
    let stack = new_stack();
    let mut idle = thread(State::Ready, false, Some(0), true);
    idle.stack = stack;
    idle.frame = first_frame(stack, boot_idle as *const () as u64, 0);
    let mut s = SCHEDULER.lock();
    s.threads.push(thread(State::Ready, true, Some(0), false));
    s.threads.push(idle);
    s.idle[0] = 1;
    s.apic_ids[0] = cpu::apic_id();
    s.cpus = 1;
    RUNNING.store(true, Ordering::Release);
}

extern "win64" fn boot_idle() -> ! {
    loop {
        cpu::halt();
    }
}

/// Registers the calling CPU and turns the caller into its idle thread.
pub fn run_idle() -> ! {
    {
        let idle = thread(State::Ready, true, None, true);
        let mut s = SCHEDULER.lock();
        let cpu = s.cpus;
        let index = s.threads.len();
        s.threads.push(Thread { pin: Some(cpu), ..idle });
        s.current[cpu] = index;
        s.idle[cpu] = index;
        s.apic_ids[cpu] = cpu::apic_id();
        s.cpus += 1;
    }
    cpu::sti();
    boot_idle()
}

fn this_cpu(s: &Scheduler) -> usize {
    let id = cpu::apic_id();
    s.apic_ids[..s.cpus].iter().position(|&a| a == id).unwrap_or(0)
}

/// Called by the interrupt handler: returns the frame to resume.
pub fn switch(frame: *mut Frame) -> *mut Frame {
    let mut s = SCHEDULER.lock();
    if s.cpus == 0 {
        return frame;
    }
    let cpu = this_cpu(&s);
    let current = s.current[cpu];
    let now = cpu::ticks();
    SLEEP_CLOCK.store(now, Ordering::Relaxed);
    let count = s.threads.len();
    // wake the sleepers that are due, and arm this CPU's timer for the earliest sub-tick one
    let now_tsc = cpu::rdtsc();
    let mut earliest = u64::MAX;
    for t in s.threads.iter_mut().filter(|t| t.until_tsc != 0) {
        if now_tsc >= t.until_tsc {
            if matches!(t.state, State::Sleeping(_)) {
                t.state = State::Ready;
            }
            t.until_tsc = 0;
        } else {
            earliest = earliest.min(t.until_tsc);
        }
    }
    if earliest != u64::MAX {
        cpu::timer_arm_before(earliest);
    }
    let mut next: Option<(u8, usize)> = None;
    if now >= s.lifted + mlfq::BOOST_TICKS {
        s.lifted = now;
        s.threads.iter_mut().for_each(|t| t.priority.lift());
    }
    // the highest level wins; within it everything after the current thread comes first, then the current one
    for step in 1..=count {
        let i = (current + step) % count;
        let t = &mut s.threads[i];
        if matches!(t.state, State::Sleeping(until) if now >= until) {
            t.state = State::Ready;
        }
        if t.state == State::Ready
            && !t.idle
            && t.pin.is_none_or(|p| p == cpu)
            && (i == current || t.on_cpu.load(Ordering::Acquire) == 0)
            && next.is_none_or(|(level, _)| t.priority.level() < level)
        {
            next = Some((t.priority.level(), i));
        }
    }
    let next = next.map_or(s.idle[cpu], |n| n.1);
    if next == current {
        return frame;
    }
    s.threads[current].frame = frame as usize;
    s.threads[next].on_cpu.store(1, Ordering::Relaxed);
    s.current[cpu] = next;
    s.switches[cpu] += 1;
    if let Some(user) = &mut s.threads[current].user {
        user.fpu.save();
    }
    let stack = s.threads[next].stack as u64;
    match &s.threads[next].user {
        Some(user) => {
            user.fpu.restore();
            cpu::set_fs_base(user.fs_base);
            cpu::set_gs_base(user.gs_base);
            cpu::set_kernel_stack(cpu, stack);
            load_root(user.root);
        }
        None => load_root(kernel_root()),
    }
    let resume = s.threads[next].frame as *mut Frame;
    // the stub releases the old thread once it is off its stack
    unsafe { (*resume).error = s.threads[current].on_cpu.as_ptr() as u64 };
    resume
}

/// The timer ticked: the running thread has used a tick of its allotment.
pub fn charge() {
    let mut s = SCHEDULER.lock();
    if s.cpus > 0 {
        let cpu = this_cpu(&s);
        let current = s.current[cpu];
        s.threads[current].priority.charge();
        s.threads[current].ticks += 1;
    }
}

/// Gives up the rest of the time slice. Does nothing with interrupts off, where
/// a spin lock may be held.
pub fn yield_now() {
    if cpu::interrupts_enabled() {
        unsafe { core::arch::asm!("int 0x81") }
    }
}

/// Does the scheduler run? Before that, nothing can sleep.
pub fn running() -> bool {
    RUNNING.load(Ordering::Acquire)
}

/// Blocks the calling thread for at least `ticks` timer ticks.
pub fn sleep(ticks: u64) {
    wait(0, ticks)
}

/// Blocks the calling thread until `wake(key)` or, at the latest, for `ticks`
/// timer ticks (a tick is 10 ms). The caller checks its condition again after
/// returning; a wake-up that comes just before the call is not lost for long.
/// Where it must not be lost at all: `prepare_wait`, check, then `yield_now` or `cancel_wait`.
pub fn wait(key: usize, ticks: u64) {
    prepare_wait(key, ticks);
    yield_now();
}

/// Blocks the calling thread for at least `microseconds`, finer than a tick: the CPU's APIC timer is armed
/// for the wake-up time (the tick rate stays 100 Hz). Before the scheduler runs it waits busily.
pub fn sleep_us(microseconds: u64) {
    wait_us(0, microseconds)
}

/// Like `wait`, with a limit in microseconds instead of ticks.
pub fn wait_us(key: usize, microseconds: u64) {
    {
        let mut s = SCHEDULER.lock();
        if s.cpus == 0 {
            drop(s);
            cpu::delay_us(microseconds);
            return;
        }
        let cpu = this_cpu(&s);
        let current = s.current[cpu];
        s.threads[current].state = State::Sleeping(u64::MAX); // only the TSC time wakes it
        s.threads[current].until_tsc = cpu::tsc_after_us(microseconds).max(1);
        s.threads[current].key = key;
    }
    yield_now();
}

/// Marks the calling thread as waiting for `key` without giving up the CPU yet: a `wake` from now on counts.
pub fn prepare_wait(key: usize, ticks: u64) {
    set_state(State::Sleeping(cpu::ticks() + ticks), key);
}

/// What was waited for is there already.
pub fn cancel_wait() {
    set_state(State::Ready, 0);
}

fn set_state(state: State, key: usize) {
    let mut s = SCHEDULER.lock();
    if s.cpus > 0 {
        let cpu = this_cpu(&s);
        let current = s.current[cpu];
        s.threads[current].state = state;
        s.threads[current].key = key;
    }
}

/// Makes the threads waiting for `key` runnable. A CPU that is idle, or busy with a thread of a lower level, is told
/// to switch to them at once instead of at its next tick.
pub fn wake(key: usize) {
    let mut targets = [0u32; 4];
    let mut count = 0;
    {
        let mut s = SCHEDULER.lock();
        let mut taken = 0u64; // CPUs that already got one of the woken threads
        for i in 0..s.threads.len() {
            let t = &mut s.threads[i];
            if t.key != key || !matches!(t.state, State::Sleeping(_)) {
                continue;
            }
            t.state = State::Ready;
            t.key = 0;
            t.until_tsc = 0;
            let (level, pin, running) = (t.priority.level(), t.pin, t.on_cpu.load(Ordering::Acquire) != 0);
            if running || count == targets.len() {
                continue; // it has not left its CPU yet, or enough CPUs are on their way
            }
            // how willingly a CPU gives up what it does: idle before the lowest level
            let rank = |c: usize| {
                let current = &s.threads[s.current[c]];
                if current.idle { u8::MAX } else { current.priority.level() }
            };
            let best = (0..s.cpus)
                .filter(|&c| taken & 1 << c == 0 && pin.is_none_or(|p| p == c) && rank(c) > level)
                .max_by_key(|&c| rank(c));
            if let Some(c) = best {
                taken |= 1 << c;
                targets[count] = s.apic_ids[c];
                count += 1;
            }
        }
    }
    targets[..count].iter().for_each(|&id| cpu::reschedule(id));
}

pub struct Handle(Arc<AtomicBool>);

impl Handle {
    pub fn finished(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    pub fn join(&self) {
        while !self.finished() {
            sleep(1);
        }
    }
}

/// Runs `job` on a new thread, on any CPU.
pub fn spawn(job: impl FnOnce() + Send + 'static) -> Handle {
    let done = Arc::new(AtomicBool::new(false));
    let signal = done.clone();
    let job: Box<Job> = Box::new(Box::new(move || {
        job();
        signal.store(true, Ordering::Release);
    }));
    let argument = Box::into_raw(job) as u64;
    // reuse the stack of a finished thread
    let reusable = |t: &Thread| t.state == State::Done && t.on_cpu.load(Ordering::Acquire) == 0;
    let free = {
        let mut s = SCHEDULER.lock();
        let found = s.threads.iter().position(reusable);
        if let Some(i) = found {
            s.threads[i].state = State::Sleeping(u64::MAX); // claimed
        }
        found.map(|i| (i, s.threads[i].stack))
    };
    let stack = free.map_or_else(new_stack, |f| f.1);
    let mut t = thread(State::Ready, false, None, false);
    t.stack = stack;
    t.frame = first_frame(stack, start as *const () as u64, argument);
    let mut s = SCHEDULER.lock();
    match free {
        // keep the old flag: the stub of another CPU may still point to it
        Some((i, _)) => {
            let slot = &mut s.threads[i];
            (slot.frame, slot.state, slot.pin, slot.user) = (t.frame, State::Ready, None, None);
            slot.priority.lift();
        }
        None => s.threads.push(t),
    }
    Handle(done)
}

/// A thread that starts in user mode with the page tables `root`.
pub fn spawn_user(entry: u64, user_stack: u64, root: u64, process: usize, gs_base: u64) -> Handle {
    spawn_frame(Frame::user(entry, user_stack), root, process, 0, 0, gs_base).0
}

/// Another thread of a process, starting with `frame`. Returns its handle and thread id.
pub fn spawn_thread(frame: Frame, root: u64, process: usize, fs_base: u64, clear_tid: u64) -> (Handle, u32) {
    spawn_frame(frame, root, process, fs_base, clear_tid, cpu::gs_base_now())
}

pub fn spawn_frame(
    first: Frame,
    root: u64,
    process: usize,
    fs_base: u64,
    clear_tid: u64,
    gs_base: u64,
) -> (Handle, u32) {
    static TID: AtomicU32 = AtomicU32::new(1);
    let done = Arc::new(AtomicBool::new(false));
    let fpu = VectorState::new();
    let tid = TID.fetch_add(1, Ordering::Relaxed);
    let user = Box::new(User { fpu, root, fs_base, gs_base, process, done: done.clone(), tid, clear_tid });
    let reusable = |t: &Thread| t.state == State::Done && t.on_cpu.load(Ordering::Acquire) == 0;
    let free = {
        let mut s = SCHEDULER.lock();
        let found = s.threads.iter().position(reusable);
        if let Some(i) = found {
            s.threads[i].state = State::Sleeping(u64::MAX); // claimed
        }
        found.map(|i| (i, s.threads[i].stack))
    };
    let stack = free.map_or_else(new_stack, |f| f.1);
    let frame = (stack - 256) as *mut Frame;
    unsafe { frame.write(first) }
    let mut s = SCHEDULER.lock();
    match free {
        Some((i, _)) => {
            let slot = &mut s.threads[i];
            (slot.frame, slot.state, slot.pin, slot.user) = (frame as usize, State::Ready, None, Some(user));
            slot.priority.lift();
        }
        None => {
            let mut t = thread(State::Ready, false, None, false);
            (t.frame, t.stack, t.user) = (frame as usize, stack, Some(user));
            s.threads.push(t);
        }
    }
    (Handle(done), tid)
}

fn with_user<R>(act: impl FnOnce(&mut User) -> R) -> Option<R> {
    let mut s = SCHEDULER.lock();
    if s.cpus == 0 {
        return None;
    }
    let cpu = this_cpu(&s);
    let current = s.current[cpu];
    s.threads[current].user.as_deref_mut().map(act)
}

/// The `process` value of the running user thread, or 0.
pub fn current_process() -> usize {
    with_user(|u| u.process).unwrap_or(0)
}

/// The thread id of the running user thread.
pub fn current_tid() -> u32 {
    with_user(|u| u.tid).unwrap_or(0)
}

/// Where the running thread wants a 0 written when it ends (0: nowhere).
pub fn set_clear_tid(address: u64) {
    with_user(|u| u.clear_tid = address);
}

pub fn clear_tid() -> u64 {
    with_user(|u| u.clear_tid).unwrap_or(0)
}

pub fn fs_base() -> u64 {
    with_user(|u| u.fs_base).unwrap_or(0)
}

/// Switches the running user thread to other page tables (after `execve`).
pub fn set_root(root: u64) {
    with_user(|u| u.root = root);
    load_root(root);
}

pub fn set_fs_base(value: u64) {
    with_user(|u| u.fs_base = value);
    cpu::set_fs_base(value);
}

pub fn gs_base() -> u64 {
    with_user(|u| u.gs_base).unwrap_or(0)
}

pub fn set_gs_base(value: u64) {
    with_user(|u| u.gs_base = value);
    cpu::set_gs_base(value);
}

/// Ends the running user thread. The caller must switch away and never return
/// to it. Interrupts must be off.
pub fn exit_user() {
    // leave the program's page tables before its owner may free them
    load_root(kernel_root());
    let mut s = SCHEDULER.lock();
    let cpu = this_cpu(&s);
    let current = s.current[cpu];
    let t = &mut s.threads[current];
    t.state = State::Done;
    if let Some(user) = t.user.take() {
        user.done.store(true, Ordering::Release);
    }
}

extern "win64" fn start(job: *mut Job) -> ! {
    (*unsafe { Box::from_raw(job) })();
    {
        let mut s = SCHEDULER.lock();
        let cpu = this_cpu(&s);
        let current = s.current[cpu];
        s.threads[current].state = State::Done;
    }
    loop {
        yield_now();
    }
}

/// (APIC id, context switches) of every running CPU.
pub fn cpus() -> Vec<(u32, u64)> {
    let mut list = Vec::with_capacity(MAX_CPUS);
    let s = SCHEDULER.lock();
    list.extend((0..s.cpus).map(|i| (s.apic_ids[i], s.switches[i])));
    list
}

/// One line per thread: number, state, priority level, CPU time in ticks, pinned CPU.
pub fn thread_list() -> Vec<alloc::string::String> {
    let s = SCHEDULER.lock();
    s.threads
        .iter()
        .enumerate()
        .filter(|(_, t)| t.state != State::Done)
        .map(|(i, t)| {
            let state = match t.state {
                State::Ready if t.on_cpu.load(Ordering::Relaxed) != 0 => "running",
                State::Ready => "ready",
                State::Sleeping(u64::MAX) => "claimed",
                State::Sleeping(_) if t.key != 0 => "waiting",
                State::Sleeping(_) => "sleeping",
                State::Done => "done",
            };
            let kind = if t.idle {
                " idle"
            } else if t.user.is_some() {
                " user"
            } else {
                ""
            };
            let pin = t.pin.map_or(alloc::string::String::new(), |p| alloc::format!(" cpu{p}"));
            alloc::format!("thread {i}: {state}{kind}{pin}, level {}, {} ms CPU", t.priority.level(), t.ticks * 10)
        })
        .collect()
}

/// Index of the CPU running the caller (it may move right afterwards).
pub fn current_cpu() -> usize {
    this_cpu(&SCHEDULER.lock())
}
