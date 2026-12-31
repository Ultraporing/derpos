//! Clock, page fault and breakpoint samples, a full buffer, a shared buffer and events of a whole CPU.

use super::ring::*;
use super::*;
use std::hint::black_box;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static WATCHED: AtomicU64 = AtomicU64::new(0);

#[inline(never)]
fn spin(ms: u64) {
    let start = Instant::now();
    let mut sum = 0u64;
    while start.elapsed() < Duration::from_millis(ms) {
        for i in 0..10_000u64 {
            sum = black_box(sum.wrapping_add(i));
        }
    }
}

fn clock() {
    let event = open(&attr(1, 0, 100_000, IP | TID | TIME | PERIOD), 0, -1);
    let ring = Ring::of(event, 16);
    say("clock event and buffer", event >= 0 && ring.is_some());
    let Some(ring) = ring else { return };
    spin(60);
    say("poll sees samples", poll(event, 0));
    let records = ring.read();
    let samples: Vec<_> = records.iter().filter(|r| r.kind == 9 && r.words.len() == 4).collect();
    say("clock samples", samples.len() >= 20);
    let own = samples.iter().all(|r| r.words[1] == u64::from(pid()) * 0x1_0000_0001 && r.words[3] == 100_000);
    say("samples name the thread and period", own);
    say("sampled addresses are the program's", samples.iter().all(|r| r.words[0] != 0 && r.words[0] < 1 << 47));
    say("times go up", samples.windows(2).all(|w| w[0].words[2] <= w[1].words[2]));
    close(event);
}

fn frequency_and_chain() {
    let mut a = attr(1, 0, 2000, IP | CALLCHAIN);
    a.0[5] |= FREQUENCY;
    let event = open(&a, 0, -1);
    let Some(ring) = Ring::of(event, 16) else { return say("frequency samples", false) };
    spin(60);
    let records = ring.read();
    say("frequency samples", records.len() >= 10 && records.len() < 1000);
    let chains = records.iter().filter(|r| r.kind == 9).all(|r| {
        // IP, number of entries, PERF_CONTEXT_USER, the IP again, callers
        r.words.len() >= 4
            && r.words[1] as usize == r.words.len() - 2
            && r.words[2] == -512i64 as u64
            && r.words[3] == r.words[0]
    });
    say("call chains", chains);
    close(event);
}

#[inline(never)]
fn deep_stack() -> u64 {
    let mut pages = [0u8; 400_000];
    for at in (0..pages.len()).rev().step_by(4096) {
        pages[at] = black_box(1);
    }
    black_box(&pages).iter().step_by(4096).map(|&b| u64::from(b)).sum::<u64>() + pages.as_ptr() as u64
}

fn faults() {
    let event = open(&attr(1, 2, 1, IP | ADDR), 0, -1);
    let Some(ring) = Ring::of(event, 16) else { return say("page fault samples", false) };
    let end = deep_stack();
    let records = ring.read();
    let inside = records.iter().filter(|r| r.kind == 9 && r.words[1].abs_diff(end) < 500_000).count();
    say("page fault samples", inside >= 16);
    close(event);
}

fn breakpoints() {
    let at = WATCHED.as_ptr() as u64;
    let event = open(&breakpoint(at, IP | ADDR), 0, -1);
    let Some(ring) = Ring::of(event, 1) else { return say("breakpoint samples", false) };
    for i in 0..3 {
        WATCHED.store(black_box(i), Ordering::SeqCst);
    }
    let records = ring.read();
    say("breakpoint samples", records.len() == 3 && records.iter().all(|r| r.kind == 9 && r.words[1] == at));
    close(event);
}

/// A buffer that fills up counts what it dropped; a read position that makes no sense only stops it.
fn full_buffer() {
    let event = open(&attr(1, 0, 50_000, IP | TID | TIME | ADDR), 0, -1);
    let Some(ring) = Ring::of(event, 1) else { return say("lost records are told", false) };
    spin(300);
    let full = ring.head() <= 4096 && ring.head() > 3800;
    say("a full buffer stops", full);
    ring.read();
    spin(20);
    let records = ring.read();
    say("lost records are told", records.iter().any(|r| r.kind == 2 && r.words[1] > 0));
    ring.set_tail(u64::MAX / 2);
    spin(10);
    ring.set_tail(ring.head());
    spin(10);
    say("a wrong read position does no harm", !ring.read().is_empty());
    close(event);
}

fn shared_buffer() {
    let first = open(&attr(1, 0, 1_000_000, IDENTIFIER), 0, -1);
    let second = open(&attr(1, 1, 1_000_000, IDENTIFIER), 0, -1);
    let Some(ring) = Ring::of(first, 16) else { return say("events share a buffer", false) };
    // SAFETY: PERF_EVENT_IOC_SET_OUTPUT takes a descriptor
    let shared = unsafe { syscall(16, second, 0x2405usize, first) } == 0;
    spin(30);
    let records = ring.read();
    let mut ids: Vec<u64> = records.iter().filter(|r| r.kind == 9).map(|r| r.words[0]).collect();
    ids.sort_unstable();
    ids.dedup();
    say("events share a buffer", shared && ids.len() == 2);
    close(first);
    close(second);
}

fn refused() {
    let event = open(&attr(1, 0, 100_000, IP), 0, -1);
    say("odd buffer sizes refused", map(event, 3) == -22);
    close(event);
    let mut fast = attr(1, 0, 10_000_000, IP);
    fast.0[5] |= FREQUENCY;
    say("too high a rate refused", open(&fast, 0, -1) == -22);
    say("unknown sample bits refused", open(&attr(1, 0, 100_000, 1 << 62), 0, -1) == -22);
    say("a CPU that is not there refused", open(&attr(1, 0, 0, 0), -1, 4000) == -22);
    say("neither thread nor CPU refused", open(&attr(1, 0, 0, 0), -1, -1) == -22);
}

fn count(descriptor: i64) -> u64 {
    let mut value = 0u64;
    // SAFETY: eight bytes of our own
    let read = unsafe { syscall(0, descriptor, &mut value as *mut u64, 8usize) };
    if read == 8 { value } else { 0 }
}

fn whole_cpu(wide: bool) {
    let first = open(&attr(1, 0, 100_000, IP | TID), -1, 0);
    if !wide {
        return say("a whole CPU is refused", first == -13);
    }
    // one of each on every CPU, so that it does not matter where this thread runs; a switch happens in the kernel
    // and counts only with the kernel not excluded
    let events: Vec<i64> = (1..64).map(|cpu| open(&attr(1, 0, 100_000, IP | TID), -1, cpu)).collect();
    let events: Vec<i64> = [first].into_iter().chain(events).filter(|&e| e >= 0).collect();
    let rings: Vec<Ring> = events.iter().filter_map(|&e| Ring::of(e, 8)).collect();
    let mut counted = attr(1, 3, 0, 0);
    counted.0[5] = 0;
    let switches: Vec<i64> = (0..64).map(|cpu| open(&counted, -1, cpu)).filter(|&e| e >= 0).collect();
    // 20 samples also where the emulator delivers timer interrupts only every few milliseconds
    spin(200);
    std::thread::sleep(Duration::from_millis(10));
    let clocks = events.iter().all(|&e| count(e) > 50_000_000);
    say("a CPU's clock and switches count", clocks && switches.iter().map(|&e| count(e)).sum::<u64>() >= 1);
    let records: Vec<Record> = rings.iter().flat_map(|r| r.read()).collect();
    let mine = records.iter().filter(|r| r.kind == 9 && r.words[1] as u32 == pid()).count();
    say("a CPU's samples", mine >= 20);
    events.iter().chain(&switches).for_each(|&e| close(e));
}

pub fn run(wide: bool) {
    clock();
    frequency_and_chain();
    faults();
    breakpoints();
    full_buffer();
    shared_buffer();
    refused();
    whole_cpu(wide);
}
