//! What the task manager shows of the programs: per program its threads, its memory and the addresses of its
//! processes (to find its threads in `task::threads`). Read from atomics the programs keep up themselves; only
//! the job list and each program's process table are locked, both briefly.

use super::jobs::JOBS;
use super::*;

/// One program in the background or in a window of the caller's console.
pub struct JobStats {
    /// The number `ps` and `kill` use.
    pub id: u32,
    pub name: String,
    /// The text console that started it.
    pub console: u8,
    /// The terminal window that runs it in the foreground, if one does.
    pub terminal: Option<u8>,
    /// None while it runs, then the exit code.
    pub exit: Option<i32>,
    /// Threads that have not ended, over all its processes.
    pub threads: u32,
    /// Bytes of memory its processes hold (pages and page tables).
    pub memory: u64,
    /// Where its processes lie: the `process` of their threads in `task::ThreadInfo`.
    pub addresses: Vec<usize>,
}

/// Every program of the caller's console: the ones `ps` lists and `kill` can end.
pub fn job_stats() -> Vec<JobStats> {
    let vt = task::console();
    let jobs = JOBS.lock();
    jobs.iter()
        .filter(|j| super::jobs::seen_from(j.console, vt))
        .map(|j| {
            let (mut threads, mut pages, mut addresses) = (0, 0, Vec::new());
            if let Some(shared) = j.shared.as_ref().filter(|_| j.exit.is_none()) {
                for (_, own) in shared.table.lock().iter() {
                    threads += own.live.load(Ordering::Relaxed);
                    pages += own.pages.load(Ordering::Relaxed) as u64;
                    addresses.push(own.address.load(Ordering::Relaxed));
                }
            }
            JobStats {
                id: j.id,
                name: j.name.clone(),
                console: j.console,
                terminal: j.terminal,
                exit: j.exit,
                threads,
                memory: pages * PAGE,
                addresses,
            }
        })
        .collect()
}
