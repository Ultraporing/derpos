//! `schedbench`: how fast the scheduler switches. Four threads that only yield, and two threads that wake each other
//! (one wait/wake round trip each way), as rates per second. On several CPUs a yield often keeps the thread where it
//! is, so the number of real switches is shown beside the rate.

use crate::{cpu, task};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

const YIELDS: u32 = 20_000;
const ROUNDS: u32 = 10_000;
const KEY: usize = 0x5C4ED_B3C;

fn switches() -> u64 {
    task::cpus().iter().map(|c| c.1).sum()
}

fn per_second(count: u64, begin: u64) -> u64 {
    let elapsed = (cpu::rdtsc() - begin).max(1) as u128;
    (count as u128 * cpu::tsc_per_second() as u128 / elapsed) as u64
}

/// Waits until `turn` holds `mine`, without losing a wake-up.
fn await_turn(turn: &AtomicU32, mine: u32) {
    while turn.load(Ordering::Acquire) != mine {
        task::prepare_wait(KEY, 1);
        if turn.load(Ordering::Acquire) == mine {
            task::cancel_wait();
            break;
        }
        task::yield_now();
    }
}

pub fn run() {
    let (before, begin) = (switches(), cpu::rdtsc());
    let handles: Vec<task::Handle> = (0..4)
        .map(|_| {
            task::spawn(|| {
                for _ in 0..YIELDS {
                    task::yield_now();
                }
            })
        })
        .collect();
    handles.iter().for_each(task::Handle::join);
    let yield_rate = per_second(4 * YIELDS as u64, begin);
    let yield_switches = switches() - before;

    let turn = Arc::new(AtomicU32::new(0));
    let (before, begin) = (switches(), cpu::rdtsc());
    let partner = {
        let turn = turn.clone();
        task::spawn(move || {
            for _ in 0..ROUNDS {
                await_turn(&turn, 1);
                turn.store(0, Ordering::Release);
                task::wake(KEY);
            }
        })
    };
    for _ in 0..ROUNDS {
        turn.store(1, Ordering::Release);
        task::wake(KEY);
        await_turn(&turn, 0);
    }
    partner.join();
    let trips = per_second(ROUNDS as u64, begin);
    let ping_switches = switches() - before;
    crate::println!(
        "schedbench: {yield_rate} yields/s ({yield_switches} switches, 4 threads), ping-pong {trips} round trips/s ({ping_switches} switches)"
    );
}
