//! Damaged and hostile volumes: fields of the metadata are changed, the checksums are made right again, and the
//! driver reads and writes what is left. Errors are fine; a panic, a huge allocation or an endless loop is not.

use crate::disk::Disk;
use crate::ops::script;
use crate::part::Volume;
use crate::seal::{self, Sealed};
use crate::walk::{self, Mount};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// What is running, for the watchdog and the allocator.
pub static ROUND: AtomicU64 = AtomicU64::new(0);
static STARTED: Mutex<Option<Instant>> = Mutex::new(None);
/// Set while the driver runs: its panics are collected, all others printed.
pub static INSIDE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub static PANIC: Mutex<String> = Mutex::new(String::new());

/// A loop that reads nothing is not seen by the read budget: the process is ended.
pub fn watchdog(seconds: u64) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let started = *STARTED.lock().unwrap();
            if started.is_some_and(|at| at.elapsed() > Duration::from_secs(seconds)) {
                eprintln!("HANG in round {}", ROUND.load(Ordering::Relaxed));
                std::process::exit(3);
            }
        }
    });
}

pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Changes one field of the structure at `lba` (of `length` bytes).
fn damage(disk: &mut Disk, rng: &mut Rng, lba: u64, length: usize) {
    let mut data = vec![0; length];
    let _ = disk.read(lba, &mut data);
    // fields lie mostly where the structure is used: its start, its end, or anywhere it is not zero
    let at = match rng.below(4) {
        0 => rng.below(128.min(length)),
        1 => length - 1 - rng.below(128.min(length)),
        _ => {
            let used: Vec<usize> = (0..length).filter(|&i| data[i] != 0).collect();
            if used.is_empty() { rng.below(length) } else { used[rng.below(used.len())] }
        }
    };
    let width = [1, 2, 4, 8][rng.below(4)];
    let at = at.min(length - width) / width * width;
    let mut old = [0; 8];
    old[..width].copy_from_slice(&data[at..at + width]);
    let big = rng.below(2) == 0;
    let value = if big {
        old[..width].reverse();
        u64::from_le_bytes(old)
    } else {
        u64::from_le_bytes(old)
    };
    let max = u64::MAX >> (64 - 8 * width);
    let new = match rng.below(12) {
        0 => 0,
        1 => 1,
        2 => max,
        3 => max >> 1,
        4 => value.wrapping_add(1),
        5 => value.wrapping_sub(1),
        6 => value.wrapping_mul(2),
        7 => value ^ 1 << rng.below(width * 8),
        8 => lba / 8,
        9 => 1 << rng.below(width * 8),
        10 => max.saturating_sub(rng.below(4096) as u64),
        _ => rng.next(),
    };
    let mut bytes = new.to_le_bytes();
    if big {
        bytes[..width].reverse();
    }
    data[at..at + width].copy_from_slice(&bytes[..width]);
    // or a whole stretch copied over another one: pointers to the wrong place, repeated records
    if rng.below(8) == 0 {
        let size = 8 + rng.below(120);
        let (from, to) = (rng.below(length - size), rng.below(length - size));
        data.copy_within(from..from + size, to);
    }
    disk.patch(lba, &data);
}

/// How far the damaged volumes got: a fuzzer that only meets refused mounts tests little.
#[derive(Default)]
pub struct Reached {
    pub read: u64,
    pub written: u64,
    pub changes: u64,
}

/// Reads everything, then makes every kind of change.
fn exercise(mount: Mount, disk: &Disk, reached: &mut Reached) {
    let mut disk = disk.clone();
    disk.budget = Some(2_000_000);
    if let Ok(Some(mut fs)) = mount(&Volume::new(disk.clone()), false) {
        reached.read += 1;
        walk::tree(&mut *fs);
        let _ = fs.space();
    }
    if let Ok(Some(mut fs)) = mount(&Volume::new(disk), true) {
        reached.written += 1;
        for (_, change) in script(12) {
            reached.changes += u64::from(change(&mut *fs).is_ok());
        }
        walk::tree(&mut *fs);
    }
}

fn filled(mount: Mount, disk: &Disk) -> Disk {
    let volume = Volume::new(disk.clone());
    if let Ok(Some(mut fs)) = mount(&volume, true) {
        // the changes without the removals at the end
        for (name, change) in script(150) {
            if !name.starts_with("remove") && !name.starts_with("rm") {
                let _ = change(&mut *fs);
            }
        }
    }
    volume.disk.lock().unwrap().clone()
}

/// One line per kind of crash, with the first round that found it.
pub fn run(fs: &str, mount: Mount, image: &[u8], seed: u64, rounds: u64, only: Option<u64>) -> (Vec<String>, Reached) {
    let mut reached = Reached::default();
    let mut base = Disk::new(image);
    // mkfs.hfsplus makes an empty volume: the driver fills it, so that there are trees to damage
    if fs == "hfsplus" {
        base = filled(mount, &base);
    }
    let sealed: Vec<Sealed> = seal::find(&mut base, fs);
    let used = base.used();
    // the rare structures (superblocks, group headers, roots) are hit as often as the many leaves and inodes
    let mut sorts: std::collections::BTreeMap<[u8; 8], Vec<Sealed>> = Default::default();
    for s in &sealed {
        sorts.entry(s.sort(&mut base)).or_default().push(*s);
    }
    if std::env::var_os("FSHOST_VERBOSE").is_some() {
        for (sort, list) in &sorts {
            println!("{:?}: {}", String::from_utf8_lossy(sort), list.len());
        }
    }
    let sorts: Vec<Vec<Sealed>> = sorts.into_values().collect();
    let mut found: Vec<(String, u64, u64)> = Vec::new();
    for round in only.map_or(0..rounds, |r| r..r + 1) {
        ROUND.store(round + 1, Ordering::Relaxed);
        let mut rng = Rng(seed.wrapping_mul(1_000_003).wrapping_add(round));
        let mut disk = base.clone();
        let mut touched = Vec::new();
        // mostly a few fields, sometimes many
        let most = 1 << rng.below(5);
        for _ in 0..1 + rng.below(most) {
            if !sealed.is_empty() && rng.below(10) != 0 {
                let sort = &sorts[rng.below(sorts.len())];
                let s = sort[rng.below(sort.len())];
                damage(&mut disk, &mut rng, s.lba, s.length);
                touched.push(s);
            } else {
                let lba = used[rng.below(used.len())];
                damage(&mut disk, &mut rng, lba, 512);
                let around = |s: &&Sealed| s.lba <= lba && lba < s.lba + (s.length / 512) as u64;
                touched.extend(sealed.iter().filter(around).copied());
            }
        }
        for s in touched {
            s.seal(&mut disk);
        }
        *STARTED.lock().unwrap() = Some(Instant::now());
        INSIDE.store(true, Ordering::Relaxed);
        let result = catch_unwind(AssertUnwindSafe(|| exercise(mount, &disk, &mut reached)));
        INSIDE.store(false, Ordering::Relaxed);
        *STARTED.lock().unwrap() = None;
        if result.is_err() {
            let what = PANIC.lock().unwrap().clone();
            match found.iter_mut().find(|f| f.0 == what) {
                Some(f) => f.2 += 1,
                None => found.push((what, round, 1)),
            }
        }
    }
    let found = found.into_iter().map(|(what, round, times)| format!("round {round} ({times} times): {what}"));
    (found.collect(), reached)
}
