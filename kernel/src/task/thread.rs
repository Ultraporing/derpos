//! A thread: its saved registers, state and place in the scheduler's lists.

use super::debug::DebugRegs;
use super::vector::VectorState;
use super::{GUARD, STACK_SIZE, mlfq};
use crate::cpu::Frame;
use crate::paging;
use alloc::alloc::{Layout, alloc_zeroed};
use alloc::boxed::Box;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum State {
    Ready, // runnable or running
    Sleeping(u64),
    Done,
}

/// Which list of its CPU a thread is linked into (through `Thread::next`).
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Link {
    None,
    Queue,
    Sleepers,
}

/// A thread lives forever at its address (slots of finished threads are reused) and is only touched under the lock of
/// the CPU in `home`: the one that runs it, or holds it in its queue or its sleepers.
pub(super) struct Thread {
    pub frame: usize, // saved frame while not running
    pub state: State,
    /// Set while a CPU uses the stack. Cleared by the interrupt stub only after
    /// it has left that stack, so no other CPU can resume the thread too early.
    pub on_cpu: AtomicU8,
    pub pin: Option<usize>,
    pub idle: bool,
    pub identity: bool, // runs on the identity map for now (`IdentityMap`)
    pub stack: usize,   // top; 0 for stacks that were not allocated here
    pub user: Option<Box<User>>,
    pub key: usize,     // what it sleeps for (see `wait`); 0: only the time
    pub until_tsc: u64, // sub-tick sleep: wake-up time in TSC counts, 0 for none
    pub priority: mlfq::Priority,
    /// Timer ticks this thread was running when they came (its CPU time in units of 10 ms).
    pub ticks: u64,
    /// The text console (0 to 5) whose output and keys belong to this thread; inherited at spawn.
    pub console: u8,
    pub id: usize,
    /// The CPU whose lock protects the thread: where it ran last, or where it waits.
    pub home: usize,
    pub link: Link,
    pub next: *mut Thread,
}

impl Thread {
    pub fn new(state: State, running: bool, pin: Option<usize>, idle: bool) -> Thread {
        Thread {
            frame: 0,
            state,
            on_cpu: AtomicU8::new(running as u8),
            pin,
            idle,
            identity: false,
            stack: 0,
            user: None,
            key: 0,
            until_tsc: 0,
            priority: Default::default(),
            ticks: 0,
            console: 0,
            id: 0,
            home: pin.unwrap_or(0),
            link: Link::None,
            next: core::ptr::null_mut(),
        }
    }
}

/// What a user mode thread has in addition.
pub(super) struct User {
    pub fpu: VectorState,
    pub debug: Arc<DebugRegs>,
    pub root: u64,        // page tables
    pub compat_root: u64, // a 32 bit program's own view of them (0: a 64 bit program)
    pub fs_base: u64,
    pub gs_base: u64,
    pub teb: u64, // a Windows program's TEB, where the kernel reaches it
    /// DS, ES, FS and GS of a 64 bit thread.
    pub data: [u16; 4],
    /// The XCR0 components its process asked for (`arch_prctl`, `EnableProcessOptionalXStateFeatures`).
    pub permitted: Arc<AtomicU64>,
    pub tls: u64,            // a 32 bit program's segment (cpu/tls.rs), 0: none
    pub selectors: [u16; 2], // its FS and GS
    /// A 16 bit program: its descriptor table, and DS and ES.
    pub ldt: Option<(Arc<[AtomicU64]>, [u16; 2])>,
    pub process: usize,
    pub done: Arc<AtomicBool>,
    pub tid: u32,
    pub clear_tid: u64, // written with 0 (and woken) when the thread ends
    pub blocked: u64,   // the signals it has blocked (bit n-1 is signal n)
}

/// A stack above an unmapped guard page; returns its top. Never freed. For the kernel's own threads and CPUs.
pub fn new_stack() -> usize {
    try_stack().expect("out of memory for a thread stack")
}

/// The same, or nothing where no such block is free.
pub(super) fn try_stack() -> Option<usize> {
    let layout = Layout::from_size_align(GUARD + STACK_SIZE, GUARD).ok()?;
    // SAFETY: the layout has a non-zero size
    let stack = unsafe { alloc_zeroed(layout) };
    if stack.is_null() {
        return None;
    }
    paging::unmap_page(stack as u64);
    Some(stack as usize + GUARD + STACK_SIZE)
}

/// A frame at the top of `stack` that enters `entry(argument)`.
pub(super) fn first_frame(stack: usize, entry: u64, argument: u64) -> usize {
    let frame = (stack - 256) as *mut Frame;
    // 8 mod 16 with 32 bytes of shadow space, as after a call
    unsafe { frame.write(Frame::new(entry, (stack - 40) as u64, argument)) }
    frame as usize
}
