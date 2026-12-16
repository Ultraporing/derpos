//! `bench disk`: throughput of a disk (#36).
//!
//!     bench disk <dX> [MiB]      reads only: sequential and random, straight from the driver and through the cache
//!     bench disk write [MiB]     writes a temporary file on the mounted volume (file system and driver)
//!     bench disk read <file>     reads a file of the mounted volume, whole and in pieces
//!
//! Disks are never written to directly: that could destroy data and would leave the cache stale.

use alloc::format;
use alloc::sync::Arc;
use alloc::vec;
use core::sync::atomic::Ordering::Relaxed;

use crate::block::{self, BlockDevice, Request, Result};
use crate::files::Files;
use crate::{cpu, println, script};

const PASSES: u64 = 3;
const RANDOM_READS: u64 = 1000;
const TEMP_FILE: &str = "derpbench.tmp";
const USAGE: &str = "usage: bench disk <dX> [MiB] | bench disk write [MiB] | bench disk read <file>";

fn fail(message: &str) {
    println!("{message}");
    script::fail();
}

pub fn run(args: &str, files: &mut Files) {
    let mut words = args.split_whitespace();
    let target = words.next().unwrap_or("");
    if target == "read" {
        let (Some(path), None) = (words.next(), words.next()) else { return fail(USAGE) };
        if cpu::tsc_per_second() == 0 {
            return fail("bench: the TSC is not calibrated on this machine");
        }
        if let Err(e) = files.stat(path).and_then(|entry| read_back(files, path, entry.size)) {
            fail(&format!("bench disk: {e}"));
        }
        return;
    }
    let mib = match words.next().map(str::parse::<u64>) {
        None => 16,
        Some(Ok(n)) if (1..=256).contains(&n) => n,
        Some(_) => return fail("bench disk: the size is 1 to 256 MiB"),
    };
    if words.next().is_some() {
        return fail(USAGE);
    }
    if cpu::tsc_per_second() == 0 {
        return fail("bench: the TSC is not calibrated on this machine");
    }
    let result = if target == "write" {
        write(files, mib)
    } else {
        let number = target.strip_prefix('d').and_then(|n| n.parse::<usize>().ok());
        let Some(disk) = number.and_then(|n| block::devices().get(n).cloned()) else { return fail(USAGE) };
        read(&disk, mib)
    };
    if let Err(e) = result {
        fail(&format!("bench disk: {e}"));
    }
}

/// Runs `pass` several times and prints the average speed and the slowest and fastest pass.
fn report(label: &str, bytes: u64, requests: u64, mut pass: impl FnMut() -> Result<()>) -> Result<()> {
    let per_second = cpu::tsc_per_second() as u128;
    let (mut total, mut best, mut worst) = (0, u64::MAX, 0);
    for _ in 0..PASSES {
        let start = cpu::rdtsc();
        pass()?;
        let cycles = cpu::rdtsc().saturating_sub(start).max(1);
        total += cycles;
        best = best.min(cycles);
        worst = worst.max(cycles);
    }
    let rate = |amount: u64, cycles: u64| (amount as u128 * per_second / cycles as u128) as u64;
    println!(
        "{label:<22} {:>7} MB/s {:>8} IOPS  ({} to {} MB/s)",
        rate(bytes * PASSES, total) / 1_000_000,
        rate(requests * PASSES, total),
        rate(bytes, worst) / 1_000_000,
        rate(bytes, best) / 1_000_000,
    );
    Ok(())
}

/// Requests in flight at once in the batched row.
const BATCH: usize = 16;
/// The random places are the same in every pass and on every boot.
const SEED: u64 = 0x9E37_79B9_7F4A_7C15;

/// The next random 4 KiB block (xorshift).
fn place(state: &mut u64, blocks: u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state % blocks
}

fn read(cached: &Arc<dyn BlockDevice>, mib: u64) -> Result<()> {
    let sector = cached.sector_size() as u64;
    let size = (mib << 20).min(cached.sector_count().saturating_mul(sector));
    let raw = cached.raw().unwrap_or_else(|| cached.clone());
    use crate::cache::{AHEAD, HITS, MISSES};
    let counts = || (HITS.load(Relaxed), MISSES.load(Relaxed), AHEAD.load(Relaxed));
    let before = counts();
    for (path, disk) in [("raw", &raw), ("cached", cached)] {
        for chunk in [4096, 65536, 1 << 20] {
            let requests = size / chunk;
            if requests == 0 {
                continue;
            }
            let mut buf = vec![0; chunk as usize];
            report(&format!("{path} seq {} KiB", chunk / 1024), requests * chunk, requests, || {
                (0..requests).try_for_each(|n| disk.read(n * (chunk / sector), &mut buf))
            })?;
        }
        let blocks = cached.sector_count() / (4096 / sector);
        if blocks == 0 {
            continue;
        }
        let mut buf = vec![0; 4096];
        report(&format!("{path} random 4 KiB"), RANDOM_READS * 4096, RANDOM_READS, || {
            let mut state = SEED;
            (0..RANDOM_READS).try_for_each(|_| disk.read(place(&mut state, blocks) * (4096 / sector), &mut buf))
        })?;
    }
    let after = counts();
    let (hits, misses, ahead) = (after.0 - before.0, after.1 - before.1, after.2 - before.2);
    println!("cache: {hits} line hits, {misses} line misses, {ahead} lines read ahead");
    // the same random places, BATCH requests in flight at once (`read_many`)
    let blocks = raw.sector_count() / (4096 / sector);
    if blocks >= BATCH as u64 {
        let mut bufs = vec![[0u8; 4096]; BATCH];
        let label = format!("raw random 4 KiB x{BATCH}");
        let reads = RANDOM_READS / BATCH as u64 * BATCH as u64;
        report(&label, reads * 4096, reads, || {
            let mut state = SEED;
            (0..RANDOM_READS / BATCH as u64).try_for_each(|_| {
                let mut requests: alloc::vec::Vec<_> = bufs
                    .iter_mut()
                    .map(|b| Request::new(place(&mut state, blocks) * (4096 / sector), &mut b[..]))
                    .collect();
                raw.read_many(&mut requests);
                block::first_error(&requests)
            })
        })?;
    }
    Ok(())
}

/// Reads a file: whole (the file system's own multi-block read) and in 4 KiB, 64 KiB and 1 MiB pieces.
/// A file larger than the cache (16 MiB) misses in every pass.
fn read_back(files: &mut Files, path: &str, size: u64) -> Result<()> {
    report("file read whole", size, 1, || {
        let data = files.read(path)?;
        if data.len() as u64 == size { Ok(()) } else { Err("the file read back has the wrong size") }
    })?;
    for chunk in [4096u64, 65536, 1 << 20] {
        let mut buf = vec![0; chunk as usize];
        let requests = size / chunk;
        use crate::cache::{HITS, MISSES};
        let before = (HITS.load(Relaxed), MISSES.load(Relaxed));
        report(&format!("file read {} KiB", chunk / 1024), requests * chunk, requests, || {
            (0..requests).try_for_each(|n| files.read_at(path, n * chunk, &mut buf).map(|_| ()))
        })?;
        let (hits, misses) = (HITS.load(Relaxed) - before.0, MISSES.load(Relaxed) - before.1);
        println!("cache: {hits} line hits, {misses} line misses in {} calls", requests * PASSES);
    }
    Ok(())
}

fn write(files: &mut Files, mib: u64) -> Result<()> {
    if files.stat(TEMP_FILE).is_ok() {
        return Err("derpbench.tmp exists already; it is left alone");
    }
    files.write(TEMP_FILE, &[])?;
    let data = super::noise(65536);
    let chunks = (mib << 20) / data.len() as u64;
    let result = report("file write 64 KiB", chunks * data.len() as u64, chunks, || {
        files.set_len(TEMP_FILE, 0)?;
        (0..chunks).try_for_each(|n| files.write_at(TEMP_FILE, n * data.len() as u64, &data))
    });
    let removed = files.remove_entry(TEMP_FILE);
    result.and(removed)
}
