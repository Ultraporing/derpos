//! Hardware instructions that speed up the algorithms of `crypto/`. This is the only place that needs `unsafe` for them;
//! `crypto/` stays safe, portable Rust and is the reference: every function here must give the same result as its
//! software twin (`selftest` checks it on the real CPU), and is only called when the CPU has the instruction.
//!
//! Instructions that use only general purpose registers (`crc32`, later `mulx`/`adx`/`bmi2`) need nothing else. Vector
//! instructions (SHA-NI, PCLMULQDQ, AVX2, AES-NI) are not allowed here yet: interrupt handlers do not save XMM/YMM, they
//! need a guarded region first (see docs/performance-research.md).

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU8, Ordering};

pub mod crc32c;

/// A CPU feature, looked up once with CPUID and remembered.
struct Feature(AtomicU8);

impl Feature {
    const fn new() -> Self {
        Feature(AtomicU8::new(0))
    }

    fn get(&self, probe: fn() -> bool) -> bool {
        match self.0.load(Ordering::Relaxed) {
            0 => {
                let yes = probe();
                self.0.store(1 + yes as u8, Ordering::Relaxed);
                yes
            }
            state => state == 2,
        }
    }
}

static SSE42: Feature = Feature::new();

/// The `crc32` instruction (SSE4.2).
pub fn sse42() -> bool {
    SSE42.get(|| {
        use core::arch::x86_64::__cpuid;
        __cpuid(1).ecx >> 20 & 1 != 0 // CPUID exists on every x86-64 CPU
    })
}

/// Compares every hardware function with its software twin. Returns (name, passed) like `crypto::selftest::run`.
pub fn selftest() -> Vec<(&'static str, bool)> {
    let mut results = Vec::new();
    if sse42() {
        results.push(("hw crc32c", crc32c::selftest()));
    }
    results
}
