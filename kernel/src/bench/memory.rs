//! Memory copy, fill and compare (the compiler's `memcpy`, `memset`, `memcmp`).
use super::{Case, Prepared, Unit, noise};

const SIZE: usize = 1 << 20;

fn prepare() -> Prepared {
    Prepared { input: noise(SIZE), work: SIZE }
}

fn copy(data: &[u8]) -> u64 {
    let mut out = alloc::vec![0u8; data.len()];
    out.copy_from_slice(data);
    out[data.len() / 2] as u64
}

fn fill(data: &[u8]) -> u64 {
    let mut out = alloc::vec![1u8; data.len()];
    out.fill(0x5A);
    out[data.len() / 3] as u64
}

fn compare(data: &[u8]) -> u64 {
    let other = data.to_vec();
    (other.as_slice() == data) as u64
}

pub const CASES: &[Case] = &[
    Case {
        group: "memory",
        name: "copy 1 MiB (with alloc)",
        requires: super::always,
        unit: Unit::Bytes,
        prepare,
        run: copy,
    },
    Case {
        group: "memory",
        name: "fill 1 MiB (with alloc)",
        requires: super::always,
        unit: Unit::Bytes,
        prepare,
        run: fill,
    },
    Case {
        group: "memory",
        name: "copy+compare 1 MiB",
        requires: super::always,
        unit: Unit::Bytes,
        prepare,
        run: compare,
    },
];
