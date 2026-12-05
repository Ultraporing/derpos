//! Preemptive scheduling of two kernel tasks on one CPU: the foreground (shell
//! or desktop) and a worker that runs one job at a time. The timer interrupt
//! switches between them. The target is built without SSE, so a task's state is
//! just the register frame the interrupt stub pushes.

use crate::cpu::{self, Frame};
use crate::sync::Lock;
use crate::{mem, paging};
use alloc::alloc::{Layout, alloc_zeroed};
use alloc::boxed::Box;

const STACK_SIZE: usize = 512 * 1024;
const GUARD: usize = 4096;

type Job = Box<dyn FnOnce() + Send>;

struct Scheduler {
    frames: [usize; 2], // saved frame of the task that is not running
    current: usize,
    ready: bool,        // the worker exists
    job: Option<Job>,
    busy: bool,         // a job is waiting or running
}

static SCHEDULER: Lock<Scheduler> = Lock::new(Scheduler { frames: [0; 2], current: 0, ready: false, job: None, busy: false });

const FOREGROUND: usize = 0;
const WORKER: usize = 1;

/// Creates the worker with its own stack above an unmapped guard page.
pub fn init() {
    let layout = Layout::from_size_align(GUARD + STACK_SIZE, GUARD).unwrap();
    let stack = unsafe { alloc_zeroed(layout) };
    assert!(!stack.is_null(), "{} bytes free: no worker stack", mem::stats().0);
    paging::unmap_page(stack as u64);
    let top = stack as usize + GUARD + STACK_SIZE;
    let frame = (top - 256) as *mut Frame;
    // 8 mod 16 with 32 bytes of shadow space, as after a call
    unsafe { frame.write(Frame::new(worker as *const () as u64, (top - 40) as u64)) }
    let mut s = SCHEDULER.lock();
    s.frames[WORKER] = frame as usize;
    s.ready = true;
}

/// Called by the interrupt handler: returns the frame to resume.
pub fn switch(frame: *mut Frame) -> *mut Frame {
    let mut s = SCHEDULER.lock();
    // an idle worker is never scheduled
    let next = if s.current == FOREGROUND && s.ready && s.busy { WORKER } else { FOREGROUND };
    if next == s.current {
        return frame;
    }
    let current = s.current;
    s.frames[current] = frame as usize;
    s.current = next;
    s.frames[next] as *mut Frame
}

/// Gives up the rest of the time slice. Does nothing with interrupts off, where
/// a spin lock may be held.
pub fn yield_now() {
    if cpu::interrupts_enabled() {
        unsafe { core::arch::asm!("int 0x81") }
    }
}

/// Starts `job` on the worker. Only one at a time: false if it is busy.
pub fn start(job: Job) -> bool {
    let mut s = SCHEDULER.lock();
    if !s.ready || s.busy {
        return false;
    }
    s.job = Some(job);
    s.busy = true;
    true
}

pub fn busy() -> bool {
    SCHEDULER.lock().busy
}

extern "win64" fn worker() -> ! {
    loop {
        let job = SCHEDULER.lock().job.take();
        if let Some(job) = job {
            job();
            SCHEDULER.lock().busy = false;
        }
        yield_now();
    }
}
