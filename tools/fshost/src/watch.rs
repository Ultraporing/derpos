//! Around every call into a driver: a time limit (a loop that reads nothing is not seen by the read budget) and the
//! limit on single allocations. Both say which file system and which step it was.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

pub const FILE_SYSTEMS: [&str; 4] = ["btrfs", "xfs", "hfsplus", "apfs"];
/// What the step number counts.
const STEPS: [&str; 5] = ["call", "round", "change", "cut", "case"];
const SECONDS: u64 = 30;

/// The index into `FILE_SYSTEMS` of the driver in use.
pub static FILE_SYSTEM: AtomicUsize = AtomicUsize::new(0);
static KIND: AtomicUsize = AtomicUsize::new(0);
static NUMBER: AtomicU64 = AtomicU64::new(0);
/// Set while a driver runs.
pub static ACTIVE: AtomicBool = AtomicBool::new(false);
static STARTED: Mutex<Option<Instant>> = Mutex::new(None);

#[derive(Clone, Copy)]
pub enum Step {
    Call,
    Round,
    Change,
    Cut,
    Case,
}

/// The driver is watched until this is dropped.
pub struct Watch;

impl Watch {
    pub fn new(step: Step, number: u64) -> Watch {
        KIND.store(step as usize, Ordering::Relaxed);
        NUMBER.store(number, Ordering::Relaxed);
        *STARTED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        ACTIVE.store(true, Ordering::Relaxed);
        Watch
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        ACTIVE.store(false, Ordering::Relaxed);
        *STARTED.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// File system, step and number, without allocating: the allocator asks for it.
pub fn place() -> (&'static str, &'static str, u64) {
    let fs = FILE_SYSTEMS[FILE_SYSTEM.load(Ordering::Relaxed) % FILE_SYSTEMS.len()];
    (fs, STEPS[KIND.load(Ordering::Relaxed) % STEPS.len()], NUMBER.load(Ordering::Relaxed))
}

/// Ends the process when a call takes too long.
pub fn start_watchdog() {
    std::thread::spawn(|| {
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let started = *STARTED.lock().unwrap_or_else(|e| e.into_inner());
            if started.is_some_and(|at| at.elapsed() > Duration::from_secs(SECONDS)) {
                let (fs, step, number) = place();
                println!("FAIL {fs}: hang in {step} {number}");
                std::process::exit(3);
            }
        }
    });
}
