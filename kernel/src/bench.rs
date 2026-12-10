//! `bench`: measures how long a shell command takes, or runs the built-in micro benchmarks of the algorithms.
//!
//!     bench [-n N] <command>     run the shell command N times (default 1) and print the time of each run
//!     bench list                 the built-in benchmarks, by group
//!     bench algos [filter]       run them (all, or the groups/names that contain `filter`)
//!     bench disk ...             disk throughput, see `bench/disk.rs`
//!
//! Modular: every group is one file in `bench/` that exports `CASES`, a list of `Case`s. A new algorithm or a
//! faster variant of an old one is one more line in its group's list (give both the same group, the table shows
//! each variant relative to the first of its group). A new group is one file and one line in `groups()`.
//!
//! Time comes from the TSC (calibrated at boot, `cpu::tsc_per_second`). Each case runs once to warm up, then
//! repeatedly for about 100 ms; the fastest run counts (interrupts and cache misses only ever make a run slower).

use alloc::string::String;
use alloc::vec::Vec;

use crate::{cpu, efi, files::Files, println, shell};

mod aead;
mod compress;
mod crc;
mod curve;
mod disk;
mod hash;
mod memory;

/// What one run of a case does, for the speed column.
#[derive(Clone, Copy, PartialEq)]
pub enum Unit {
    /// `work` is a number of bytes: shown as MB/s.
    Bytes,
    /// `work` is a number of operations: shown as operations per second.
    Ops,
}

/// The input of a case and how much work one run on it is. Built once, outside of the measured time.
pub struct Prepared {
    pub input: Vec<u8>,
    pub work: usize,
}

pub struct Case {
    pub group: &'static str,
    pub name: &'static str,
    /// The CPU feature the case needs; the case is skipped (listed as unavailable) without it.
    pub requires: fn() -> bool,
    pub unit: Unit,
    pub prepare: fn() -> Prepared,
    /// One run. Returns a value that depends on the result, so the work cannot be optimized away.
    pub run: fn(&[u8]) -> u64,
}

/// All groups. A new file in `bench/` is listed here.
fn groups() -> [&'static [Case]; 6] {
    [crc::CASES, hash::CASES, aead::CASES, curve::CASES, compress::CASES, memory::CASES]
}

pub fn always() -> bool {
    true
}

/// `len` bytes that look random and are the same on every boot.
pub fn noise(len: usize) -> Vec<u8> {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

/// `len` bytes of text-like data (words from a small list), which compresses the way real text does.
pub fn text(len: usize) -> Vec<u8> {
    const WORDS: [&str; 16] = [
        "the ",
        "kernel ",
        "reads ",
        "files ",
        "from ",
        "disk ",
        "and ",
        "runs ",
        "programs ",
        "of ",
        "other ",
        "systems ",
        "without ",
        "trust ",
        "in ",
        "them. ",
    ];
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    let mut out = Vec::with_capacity(len + 16);
    while out.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend_from_slice(WORDS[(state >> 33) as usize % WORDS.len()].as_bytes());
    }
    out.truncate(len);
    out
}

/// The time of the fastest run in TSC cycles.
fn measure(case: &Case, input: &[u8], per_second: u64) -> u64 {
    let mut sink = (case.run)(input); // warm up: code, tables and the input are in the cache afterwards
    let budget = per_second / 10;
    let (mut best, mut total, mut runs) = (u64::MAX, 0u64, 0u32);
    while (total < budget || runs < 3) && runs < 10_000 {
        let start = cpu::rdtsc();
        sink = sink.wrapping_add((case.run)(input));
        let cycles = cpu::rdtsc().saturating_sub(start).max(1);
        best = best.min(cycles);
        total += cycles;
        runs += 1;
    }
    core::hint::black_box(sink);
    best
}

fn algos(filter: &str) {
    let per_second = cpu::tsc_per_second();
    if per_second == 0 {
        println!("bench: the TSC is not calibrated on this machine");
        return;
    }
    let mut shown = 0;
    for cases in groups() {
        let mut first: Option<u64> = None;
        let mut group = "";
        for case in cases {
            if case.group != group {
                group = case.group;
                first = None;
            }
            let label = alloc::format!("{}/{}", case.group, case.name);
            if !filter.is_empty() && !label.contains(filter) {
                continue;
            }
            if !(case.requires)() {
                println!("{label:<28} not available on this CPU");
                continue;
            }
            let Prepared { input, work } = (case.prepare)();
            let cycles = measure(case, &input, per_second);
            // work per second, in units (bytes or operations)
            let rate = (work as u128 * per_second as u128 / cycles as u128) as u64;
            let shown_rate = match case.unit {
                Unit::Bytes => alloc::format!("{:>9} MB/s", rate / 1_000_000),
                Unit::Ops => alloc::format!("{:>9} op/s", rate),
            };
            let versus = match first {
                None => {
                    first = Some(rate);
                    String::new()
                }
                Some(base) if base > 0 => alloc::format!("  {}.{:02}x", rate / base, rate * 100 / base % 100),
                Some(_) => String::new(),
            };
            println!("{label:<28} {shown_rate}{versus}");
            shown += 1;
        }
    }
    if shown == 0 {
        println!("bench: nothing matches '{filter}' (bench list shows the benchmarks)");
    }
}

fn list() {
    for cases in groups() {
        for case in cases {
            println!("{}/{}", case.group, case.name);
        }
    }
}

/// Runs `line` as a shell command `count` times and prints the time of each run.
fn command(line: &str, count: u32, runtime: &efi::RuntimeServices, files: &mut Files) {
    let per_second = cpu::tsc_per_second();
    if per_second == 0 {
        println!("bench: the TSC is not calibrated on this machine");
        return;
    }
    let micros = |cycles: u64| (cycles as u128 * 1_000_000 / per_second as u128) as u64;
    let show = |us: u64| alloc::format!("{}.{:03} ms", us / 1000, us % 1000);
    let mut times = Vec::new();
    for _ in 0..count {
        let start = cpu::rdtsc();
        shell::execute(line, runtime, files);
        times.push(micros(cpu::rdtsc().saturating_sub(start)));
    }
    let (min, max) = (times.iter().min().copied().unwrap_or(0), times.iter().max().copied().unwrap_or(0));
    let avg = times.iter().sum::<u64>() / times.len().max(1) as u64;
    if count == 1 {
        println!("bench: {}", show(min));
    } else {
        println!("bench: {count} runs, min {}, avg {}, max {}", show(min), show(avg), show(max));
    }
}

pub fn run(args: &str, runtime: &efi::RuntimeServices, files: &mut Files) {
    let args = args.trim();
    let (word, rest) = args.split_once(' ').unwrap_or((args, ""));
    match word {
        "" => {
            println!(concat!(
                "usage: bench [-n N] <command> | bench list | bench algos [filter]",
                " | bench disk <dX|write> [MiB] | bench disk read <file>"
            ))
        }
        "list" => list(),
        "algos" => algos(rest.trim()),
        "disk" => disk::run(rest, files),
        "-n" => {
            let (n, line) = rest.trim().split_once(' ').unwrap_or((rest, ""));
            match n.parse::<u32>() {
                Ok(n) if (1..=1000).contains(&n) && !line.trim().is_empty() => {
                    if line.trim().starts_with("bench") {
                        println!("bench: no bench inside of bench");
                    } else {
                        command(line.trim(), n, runtime, files);
                    }
                }
                _ => println!("usage: bench -n <1..1000> <command>"),
            }
        }
        "bench" => println!("bench: no bench inside of bench"),
        _ => command(args, 1, runtime, files),
    }
}
