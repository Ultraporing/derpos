//! Random numbers: a ChaCha20 generator with fast key erasure, seeded from the
//! CPU's RDRAND/RDSEED. Without them (old CPUs, QEMU's default CPU) the seed
//! comes from timing jitter, which is NOT secure: `hardware()` tells which one
//! is in use and TLS refuses to start without it unless told otherwise.

use crate::crypto::chacha20poly1305::chacha_block;
use crate::crypto::sha256::Sha256;
use crate::sync::Lock;
use core::arch::x86_64::{__cpuid, __cpuid_count, _rdtsc};
use core::sync::atomic::{AtomicBool, Ordering};

struct State {
    key: [u8; 32],
    counter: u64,
    seeded: bool,
}

static RNG: Lock<State> = Lock::new(State { key: [0; 32], counter: 0, seeded: false });
static HARDWARE: AtomicBool = AtomicBool::new(false);

/// Does the seed come from a hardware generator?
pub fn hardware() -> bool {
    seed_if_needed();
    HARDWARE.load(Ordering::Relaxed)
}

#[target_feature(enable = "rdrand")]
unsafe fn rdrand64() -> Option<u64> {
    let mut value = 0u64;
    for _ in 0..10 {
        if core::arch::x86_64::_rdrand64_step(&mut value) == 1 {
            return Some(value);
        }
    }
    None
}

#[target_feature(enable = "rdseed")]
unsafe fn rdseed64() -> Option<u64> {
    let mut value = 0u64;
    for _ in 0..100 {
        if core::arch::x86_64::_rdseed64_step(&mut value) == 1 {
            return Some(value);
        }
    }
    None
}

fn gather() -> ([u8; 32], bool) {
    let mut hash = Sha256::new();
    let leaf1 = __cpuid(1);
    let has_rdrand = leaf1.ecx >> 30 & 1 != 0;
    let has_rdseed = __cpuid(0).eax >= 7 && __cpuid_count(7, 0).ebx >> 18 & 1 != 0;
    let mut hardware = false;
    if has_rdrand || has_rdseed {
        let mut words = 0;
        for _ in 0..8 {
            let word = unsafe { if has_rdseed { rdseed64().or_else(|| rdrand64()) } else { rdrand64() } };
            if let Some(w) = word {
                hash.update(&w.to_le_bytes());
                words += 1;
            }
        }
        hardware = words >= 4;
    }
    // always mix in the time stamp counter and the clock: not secret, but it does no harm
    for _ in 0..256 {
        hash.update(&unsafe { _rdtsc() }.to_le_bytes());
        core::hint::spin_loop();
    }
    hash.update(&crate::clock::unix_time().to_le_bytes());
    (hash.finish(), hardware)
}

fn seed_if_needed() {
    if RNG.lock().seeded {
        return;
    }
    let (seed, hardware) = gather();
    let mut state = RNG.lock();
    if !state.seeded {
        state.key = seed;
        state.seeded = true;
        HARDWARE.store(hardware, Ordering::Relaxed);
    }
}

/// Fills `out` with random bytes.
pub fn fill(out: &mut [u8]) {
    seed_if_needed();
    let mut state = RNG.lock();
    for chunk in out.chunks_mut(32) {
        let mut nonce = [0u8; 12];
        nonce[..8].copy_from_slice(&state.counter.to_le_bytes());
        state.counter += 1;
        let block = chacha_block(&state.key, 0, &nonce);
        state.key.copy_from_slice(&block[..32]); // the old key is gone
        chunk.copy_from_slice(&block[32..32 + chunk.len()]);
    }
}

pub fn bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    fill(&mut out);
    out
}
