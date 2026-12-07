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
        run: |d| {
            let mut state = [1u32, 2, 3, 4, 5, 6, 7, 8];
            d.as_chunks::<64>().0.iter().for_each(|b| sha256::compress_soft(&mut state, b));
            state[0] as u64
        },
    },
    Case {
        group: "sha256",
        name: "SHA extensions (guard per 4 KiB)",
        requires: crate::hw::sha,
        unit: Unit::Bytes,
        prepare,
        run: |d| {
            let mut state = [1u32, 2, 3, 4, 5, 6, 7, 8];
            crate::hw::sha256::compress_blocks(&mut state, d.as_chunks::<64>().0);
            state[0] as u64
        },
    },
    Case {
        group: "sha256",
        name: "SHA extensions, 512 bytes (guard each)",
        requires: crate::hw::sha,
        unit: Unit::Bytes,
        prepare,
        run: |d| {
            let mut state = [1u32, 2, 3, 4, 5, 6, 7, 8];
            d.chunks_exact(512).for_each(|c| crate::hw::sha256::compress_blocks(&mut state, c.as_chunks::<64>().0));
            state[0] as u64
        },
    },
    Case {
        group: "sha256",
        name: "software, 512 bytes",
        requires: super::always,
        unit: Unit::Bytes,
        prepare,
        run: |d| {
            let mut state = [1u32, 2, 3, 4, 5, 6, 7, 8];
            for c in d.chunks_exact(512) {
                c.as_chunks::<64>().0.iter().for_each(|b| sha256::compress_soft(&mut state, b));
            }
            state[0] as u64
        },
    },
    Case {
        group: "sha256",
        name: "sha256() as the kernel calls it",
        requires: super::always,
        unit: Unit::Bytes,
        prepare,
        run: |d| sha256::sha256(d)[0] as u64,
    },
    Case {
        group: "simd guard",
        name: "with_simd, empty (saves + restores the vector state)",
        requires: crate::hw::simd::available,
        unit: Unit::Ops,
        prepare: || Prepared { input: noise(64), work: 1000 },
        run: |d| {
            let mut n = 0u64;
            for _ in 0..1000 {
                n += crate::hw::simd::with_simd(|| core::hint::black_box(d[0]) as u64);
            }
            n
        },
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
