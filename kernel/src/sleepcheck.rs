//! `sleeptest`: checks that sleeps finer than a 10 ms tick work.

use crate::{cpu, task};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// Sleeps 200 times 1 ms (a tick-only sleep would need 2 s), four threads at once, and a wake-up before the limit.
pub fn run() {
    let per_us = (cpu::tsc_per_second() / 1_000_000).max(1);
    let start = cpu::rdtsc();
    for _ in 0..200 {
        task::sleep_us(1000);
    }
    let elapsed_us = (cpu::rdtsc() - start) / per_us;
    let ok_single = (200_000..=600_000).contains(&elapsed_us);

    // several sleepers of different lengths, on whatever CPUs: none may wake early
    static EARLY: AtomicU64 = AtomicU64::new(0);
    EARLY.store(0, Ordering::Relaxed);
    let handles: Vec<task::Handle> = (1..=4u64)
        .map(|n| {
            task::spawn(move || {
                for _ in 0..20 {
                    let begin = cpu::rdtsc();
                    task::sleep_us(n * 250);
                    if (cpu::rdtsc() - begin) / per_us < n * 250 {
                        EARLY.fetch_add(1, Ordering::Relaxed);
                    }
                }
            })
        })
        .collect();
    handles.iter().for_each(task::Handle::join);
    let early = EARLY.load(Ordering::Relaxed);

    // wait_us with a key: wake() ends it long before the limit
    let begin = cpu::rdtsc();
    let waiter = task::spawn(|| task::wait_us(0x5EED, 2_000_000));
    while !waiter.finished() && (cpu::rdtsc() - begin) / per_us < 1_000_000 {
        task::sleep_us(500);
        task::wake(0x5EED); // repeated: the waiter may not have started to wait yet
    }
    waiter.join();
    let ok_wake = (cpu::rdtsc() - begin) / per_us < 1_000_000;

    let ok = ok_single && early == 0 && ok_wake;
    crate::println!(
        "sleeptest: {} (200 x 1 ms took {elapsed_us} us, early wake-ups {early}, wake {})",
        if ok { "OK" } else { "FAILED" },
        if ok_wake { "ok" } else { "late" }
    );
}
