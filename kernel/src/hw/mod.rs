//! Hardware instructions that speed up the algorithms of `crypto/`. This is the only place that needs `unsafe` for them;
//! `crypto/` stays safe, portable Rust and is the reference: every function here must give the same result as its
//! software twin (`selftest` checks it on the real CPU), and is only called when the CPU has the instruction.
//!
//! Instructions that use only general purpose registers (`crc32`, later `mulx`/`adx`/`bmi2`) need nothing else. Vector
//! instructions (SHA-NI, PCLMULQDQ, AVX2, AES-NI) run inside `simd::with_simd`, which saves and restores the vector
//! registers with interrupts off (see `simd.rs`), a few KiB at a time.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU8, Ordering};

pub mod aes;
pub mod crc32;
pub mod crc32c;
pub mod sha256;
pub mod simd;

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
static PCLMUL: Feature = Feature::new();
static SHA: Feature = Feature::new();
static AES: Feature = Feature::new();

/// The `crc32` instruction (SSE4.2).
pub fn sse42() -> bool {
    SSE42.get(|| {
        use core::arch::x86_64::__cpuid;
        __cpuid(1).ecx >> 20 & 1 != 0 // CPUID exists on every x86-64 CPU
    })
}

/// PCLMULQDQ with SSE4.1 (carry-less multiplication for CRC folding) and a usable vector guard.
pub fn pclmul() -> bool {
    PCLMUL.get(|| {
        use core::arch::x86_64::__cpuid;
        let c = __cpuid(1).ecx;
        simd::available() && c >> 1 & 1 != 0 && c >> 19 & 1 != 0
    })
}

/// The SHA extensions (SHA-256 instructions) with SSSE3, SSE4.1 and a usable vector guard.
pub fn sha() -> bool {
    SHA.get(|| {
        use core::arch::x86_64::{__cpuid, __cpuid_count};
        let c = __cpuid(1).ecx;
        simd::available()
            && __cpuid(0).eax >= 7
            && __cpuid_count(7, 0).ebx >> 29 & 1 != 0
            && c >> 9 & 1 != 0
            && c >> 19 & 1 != 0
    })
}

/// The AES instructions and a usable vector guard.
pub fn aes_ni() -> bool {
    AES.get(|| {
        use core::arch::x86_64::__cpuid;
        simd::available() && __cpuid(1).ecx >> 25 & 1 != 0
    })
}

/// Compares every hardware function with its software twin. Returns (name, passed) like `crypto::selftest::run`.
pub fn selftest() -> Vec<(&'static str, bool)> {
    let mut results = Vec::new();
    if simd::available() {
        results.push(("hw simd guard", simd::selftest()));
    }
    if sse42() {
        results.push(("hw crc32c", crc32c::selftest()));
    }
    if pclmul() {
        results.push(("hw crc32 pclmul", crc32::selftest()));
    }
    if sha() {
        results.push(("hw sha256", sha256::selftest()));
    }
    results
}
