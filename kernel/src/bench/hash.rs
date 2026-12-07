//! Hashes. SHA-NI and AVX2 variants get their own lines here when they exist.
use super::{Case, Prepared, Unit, noise};
use crate::crypto::{lz4, sha256, sha512};

const SIZE: usize = 1 << 20;

fn prepare() -> Prepared {
    Prepared { input: noise(SIZE), work: SIZE }
}

pub const CASES: &[Case] = &[
    Case {
        group: "sha256",
        name: "software",
        requires: super::always,
        unit: Unit::Bytes,
        prepare,
        run: |d| sha256::sha256(d)[0] as u64,
    },
    Case {
        group: "sha512",
        name: "software",
        requires: super::always,
        unit: Unit::Bytes,
        prepare,
        run: |d| sha512::sha512(d)[0] as u64,
    },
    Case {
        group: "xxh32",
        name: "software",
        requires: super::always,
        unit: Unit::Bytes,
        prepare,
        run: |d| lz4::xxh32(d) as u64,
    },
];
