//! Creating and ending threads. Threads are never freed: the slot and stack of a finished one wait on a list for the
//! next `spawn`. A new thread goes to an idle CPU if there is one, else into the queue of the spawning CPU.

use super::control::Control;
use super::rq::{HINTS, IDLE, RQ, count, this_cpu, with_local};
use super::thread::{Link, State, Thread, User, first_frame, new_stack, try_stack};
use super::vector::VectorState;
use super::{Job, kernel_root, load_root, yield_now};
use crate::cpu::{self, Frame, features};
use crate::sync::Lock;
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// A pointer to a thread, which lives forever.
pub(super) struct Ptr(pub *mut Thread);

unsafe impl Send for Ptr {}

/// Every thread there is, for the listing.
pub(super) static ALL: Lock<Vec<Ptr>> = Lock::new(Vec::new());

/// Threads that have ended, linked through `next`.
static FREE: Lock<Ptr> = Lock::new(Ptr(null_mut()));

/// A thread has ended and the CPU left it: its slot may be reused once the stub has released the stack.
pub(super) fn release(t: *mut Thread) {
    let mut free = FREE.lock();
    unsafe { (*t).next = free.0 };
    free.0 = t;
}

/// A thread slot with its stack, claimed for a thread of a program before anything is done that could not be taken
/// back. Dropped unused, it waits for the next thread.
pub struct Slot(*mut Thread, Option<Box<dyn Fn() -> bool + Send + Sync>>, u32);

impl Slot {
    /// The thread starts suspended; `doom` says when its program ends.
    pub fn suspended(&mut self, doom: impl Fn() -> bool + Send + Sync + 'static) {
        self.1 = Some(Box::new(doom));
    }

    /// The thread gets the id `tid` instead of a new one: a Linux program's first thread has its process's.
    pub fn named(&mut self, tid: u32) {
        self.2 = tid;
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        release(self.0);
    }
}

/// A slot for a program's thread; None where there is no memory for one. Stacks are kept once made, so their number is
/// bounded for all programs together as for one (`limits::threads`).
pub fn reserve() -> Option<Slot> {
    if let Some(t) = free_slot() {
        return Some(Slot(t, None, 0));
    }
    if ALL.lock().len() >= crate::limits::threads() as usize || (crate::mem::spare() as u64) < 8 << 20 {
        return None;
    }
    new_slot(try_stack()?).map(|t| Slot(t, None, 0))
}

/// A slot of an ended thread whose stack is free.
fn free_slot() -> Option<*mut Thread> {
    let mut free = FREE.lock();
    let mut link: *mut *mut Thread = &mut free.0;
    while let Some(t) = unsafe { (*link).as_mut() } {
        if t.on_cpu.load(Ordering::Acquire) == 0 {
            let found = unsafe { *link };
            unsafe { *link = t.next };
            return Some(found);
        }
        link = &mut t.next;
    }
    None
}

fn new_slot(stack: usize) -> Option<*mut Thread> {
    let t = Box::leak(Box::new(Thread::new(State::Done, false, None, false)));
    t.stack = stack;
    let mut all = ALL.lock();
    t.id = all.len();
    let t: *mut Thread = t;
    all.push(Ptr(t));
    Some(t)
}

/// A slot for one of the kernel's own threads.
fn slot() -> *mut Thread {
    free_slot().or_else(|| new_slot(new_stack())).expect("out of memory for a thread")
}

/// Where a new thread starts: an idle CPU, claimed, or the calling one.
fn placement() -> (usize, bool) {
    let idle = IDLE.load(Ordering::Relaxed);
    if idle != 0 {
        let bit = idle & idle.wrapping_neg();
        if IDLE.fetch_and(!bit, Ordering::AcqRel) & bit != 0 {
            return (bit.trailing_zeros() as usize, true);
        }
    }
    let was_on = cpu::interrupts_enabled();
    cpu::cli();
    let here = this_cpu(count());
    if was_on {
        cpu::sti();
    }
    (here, false)
}

/// Gives a ready thread to a CPU's queue; `fill` sets it up first, under the lock that protects it.
fn start_thread(t: *mut Thread, fill: impl FnOnce(&mut Thread)) {
    let console = super::console(); // a new thread works for the console of its parent
    let (cpu, message) = placement();
    {
        let mut rq = RQ[cpu].0.lock();
        let th = unsafe { &mut *t };
        fill(th);
        th.console = console;
        th.priority.lift();
        (th.state, th.key, th.until_tsc, th.pin, th.idle, th.ticks) = (State::Ready, 0, 0, None, false, 0);
        th.link = Link::None;
        rq.push(t);
    }
    if message {
        cpu::reschedule(HINTS[cpu].apic.load(Ordering::Relaxed));
    }
}

#[derive(Clone)]
pub struct Handle(pub(super) Arc<AtomicBool>);

impl Handle {
    pub fn finished(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    pub fn join(&self) {
        while !self.finished() {
            super::sleep(1);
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
    let t = slot();
    start_thread(t, |th| {
        th.frame = first_frame(th.stack, start as *const () as u64, argument);
        th.user = None;
    });
    Handle(done)
}

/// A thread that starts in user mode with the page tables `root`.
pub fn spawn_user(slot: Slot, entry: u64, user_stack: u64, root: u64, process: usize, gs_base: u64) -> (Handle, u32) {
    start_user(
        slot,
        Frame::user(entry, user_stack),
        root,
        0,
        process,
        0,
        0,
        gs_base,
        (0, [0; 2]),
        None,
        reserve_tid(),
        false,
        false,
    )
}

/// The first thread of a 32 bit program: `root` is the kernel's view of its memory, `compat_root` its own.
pub fn spawn_user32(
    slot: Slot,
    entry: u64,
    user_stack: u64,
    root: u64,
    compat_root: u64,
    process: usize,
) -> (Handle, u32) {
    let frame = Frame::user32(entry, user_stack);
    start_user(slot, frame, root, compat_root, process, 0, 0, 0, (0, [0; 2]), None, reserve_tid(), false, false)
}

/// A thread of a 32 bit Windows program: FS names the slot that holds `tls` (its environment block, which
/// the kernel reaches at `teb`). `clear_tid` is the thread's handle, 0 for the first one.
pub fn spawn_win32(
    slot: Slot,
    frame: Frame,
    root: u64,
    compat_root: u64,
    process: usize,
    tls: u64,
    teb: u64,
    clear_tid: u64,
    tid: u32,
) -> (Handle, u32) {
    let fs = cpu::TLS_ENTRY as u16 * 8 + 3;
    start_user(slot, frame, root, compat_root, process, 0, clear_tid, teb, (tls, [fs, 0]), None, tid, false, false)
}

/// The thread of a 16 bit Windows program: `ldt` holds its segments, `data` what DS and ES start with.
pub fn spawn_user16(
    slot: Slot,
    frame: Frame,
    root: u64,
    compat_root: u64,
    process: usize,
    ldt: Arc<[AtomicU64]>,
    data: [u16; 2],
) -> (Handle, u32) {
    let segments = (0, [0; 2]);
    start_user(
        slot,
        frame,
        root,
        compat_root,
        process,
        0,
        0,
        0,
        segments,
        Some((ldt, data)),
        reserve_tid(),
        false,
        false,
    )
}

/// Another thread of a process, starting with `frame`. Returns its handle and thread id.
pub fn spawn_thread(
    slot: Slot,
    frame: Frame,
    root: u64,
    process: usize,
    fs_base: u64,
    clear_tid: u64,
) -> (Handle, u32) {
    let gs = cpu::gs_base_now();
    start_user(slot, frame, root, 0, process, fs_base, clear_tid, gs, (0, [0; 2]), None, reserve_tid(), true, false)
}

/// A thread of a 64 bit Windows program, starting with `frame`; GS names its environment block.
pub fn spawn_win64(slot: Slot, frame: Frame, root: u64, process: usize, clear_tid: u64, gs_base: u64) -> (Handle, u32) {
    let none = (0, [0; 2]);
    start_user(slot, frame, root, 0, process, 0, clear_tid, gs_base, none, None, reserve_tid(), false, true)
}

/// Another thread of a 32 bit program (fork, clone). `segments` is its thread storage descriptor and the FS and GS
/// selectors it starts with.
pub fn spawn_thread32(
    slot: Slot,
    frame: Frame,
    root: u64,
    compat_root: u64,
    process: usize,
    clear_tid: u64,
    segments: (u64, [u16; 2]),
) -> (Handle, u32) {
    start_user(slot, frame, root, compat_root, process, 0, clear_tid, 0, segments, None, reserve_tid(), true, false)
}

/// A thread id of its own, for a thread whose memory names it before it starts.
pub fn reserve_tid() -> u32 {
    static TID: AtomicU32 = AtomicU32::new(1);
    TID.fetch_add(1, Ordering::Relaxed)
}

fn start_user(
    slot: Slot,
    first: Frame,
    root: u64,
    compat_root: u64,
    process: usize,
    fs_base: u64,
    clear_tid: u64,
    gs_base: u64,
    segments: (u64, [u16; 2]),
    ldt: Option<(Arc<[AtomicU64]>, [u16; 2])>,
    tid: u32,
    inherit: bool,
    windows64: bool,
) -> (Handle, u32) {
    let tid = if slot.2 != 0 { slot.2 } else { tid };
    let done = Arc::new(AtomicBool::new(false));
    // clone and fork hand on the registers (but not the tiles), the permissions and the data selectors
    let mut fpu = VectorState::new();
    if inherit {
        fpu.save();
        fpu.forget(features::TILE_CONFIG | features::TILE_DATA);
    }
    let (mut data, permitted) = super::user::heritage(process, inherit);
    // 64 bit Windows gives its threads the user data segment in DS and ES
    if windows64 {
        data = [cpu::USER_DATA as u16, cpu::USER_DATA as u16, 0, 0];
    }
    let control: Arc<Control> = Arc::default();
    super::control::register(process, tid, clear_tid, &control);
    let user = Box::new(User {
        fpu,
        control: control.clone(),
        root,
        compat_root,
        fs_base,
        gs_base,
        teb: gs_base,
        data,
        permitted,
        tls: segments.0,
        selectors: segments.1,
        ldt,
        process,
        done: done.clone(),
        tid,
        clear_tid,
        blocked: super::blocked_signals(), // a new thread (clone, fork) has the mask of the one that makes it
    });
    let mut slot = slot;
    let t = slot.0;
    if let Some(doom) = slot.1.take() {
        control.start_suspended(doom);
    }
    if inherit {
        super::perf::inherit(&control);
    }
    control.attach(t);
    core::mem::forget(slot); // taken
    start_thread(t, |th| {
        let frame = (th.stack - 256) as *mut Frame;
        unsafe { frame.write(first) }
        th.frame = frame as usize;
        th.user = Some(user);
    });
    (Handle(done), tid)
}

/// Ends the running user thread. The caller must switch away and never return
/// to it. Interrupts must be off.
pub fn exit_user() {
    // leave the program's page tables before its owner may free them
    load_root(kernel_root());
    finish(true);
}

/// The running thread is done; it is never queued again.
fn finish(user: bool) {
    with_local(|rq, cpu| {
        let t = rq.current;
        rq.remove_sleeper(t);
        let t = unsafe { &mut *t };
        t.state = State::Done;
        if user && let Some(user) = t.user.take() {
            // what was counted goes to the events, and no counter stays on for the next thread
            super::perf::switch_out(cpu, &user.control, true);
            user.control.end();
            user.done.store(true, Ordering::Release);
        }
    });
}

pub(super) extern "win64" fn start(job: *mut Job) -> ! {
    (*unsafe { Box::from_raw(job) })();
    finish(false);
    loop {
        yield_now();
    }
}
