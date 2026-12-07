//! Authenticated encryption (TLS records). AVX2 ChaCha and AES-GCM get their own lines when they exist.
use super::{Case, Prepared, Unit, noise};
use crate::crypto::chacha20poly1305;

const SIZE: usize = 16 * 1024; // one TLS record

fn prepare() -> Prepared {
    Prepared { input: noise(SIZE), work: SIZE }
}

fn seal(data: &[u8]) -> u64 {
    let mut buffer = data.to_vec(); // the copy is a few percent of the time
    let tag = chacha20poly1305::seal(&[7; 32], &[9; 12], b"", &mut buffer);
    tag[0] as u64 ^ buffer[0] as u64
}

pub const CASES: &[Case] = &[Case {
    group: "chacha20poly1305",
    name: "seal 16 KiB",
    requires: super::always,
    unit: Unit::Bytes,
    prepare,
    run: seal,
}];
