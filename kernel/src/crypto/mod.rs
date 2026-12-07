//! Checksums, hashes, compression and the building blocks of TLS 1.3 (ChaCha20-Poly1305, X25519, HKDF). Safe Rust, only core and alloc, and no
//! references to the rest of the kernel, so the host tests can include it.
//!
//! Decompressors take untrusted input: they return an error instead of
//! panicking and never produce more than the caller's `max_out` bytes.
//! No hardware acceleration: it would need `unsafe`, and the SHA and carry-less
//! multiply instructions also use XMM registers, which interrupts do not save.

#![forbid(unsafe_code)]

pub mod aes;
pub mod bignum;
pub mod chacha20poly1305;
mod compare;
pub mod crc32;
pub mod der;
pub mod ecdsa;
pub mod hash;
pub mod hkdf;
pub mod hmac;
pub mod inflate;
pub mod lz4;
pub mod lzo;
mod output;
pub mod pbkdf2;
pub mod rsa;
mod sample;
pub mod selftest;
pub mod sha256;
pub mod sha512;
pub mod tlstest;
pub mod vectors;
pub mod x25519;
pub mod x509;
pub mod xts;
pub mod zstd;
mod zstdtest;

use alloc::vec::Vec;

pub type Result<T> = core::result::Result<T, &'static str>;

/// Makes room for `n` more bytes without exceeding `max` bytes in total.
/// Running out of heap is an error here, not a panic.
fn reserve(out: &mut Vec<u8>, n: usize, max: usize) -> Result<()> {
    if n > max.saturating_sub(out.len()) {
        return Err("output too large");
    }
    out.try_reserve(n).map_err(|_| "out of memory")
}

/// Appends `length` bytes starting `distance` back; the ranges may overlap.
/// The caller has checked `0 < distance <= out.len()` and reserved the room.
fn copy_match(out: &mut Vec<u8>, distance: usize, mut length: usize) {
    let start = out.len() - distance;
    while length > 0 {
        // Everything from `start` on repeats with period `distance`, so each
        // round can copy all of it.
        let n = length.min(out.len() - start);
        out.extend_from_within(start..start + n);
        length -= n;
    }
}
