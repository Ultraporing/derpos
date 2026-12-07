//! CRC32 and CRC32C. The table versions are the baseline; hardware versions (the `crc32` instruction, PCLMULQDQ
//! folding) get their own lines here when they exist.
use super::{Case, Prepared, Unit, noise};
use crate::crypto::crc32;

const SIZE: usize = 1 << 20;

fn prepare() -> Prepared {
    Prepared { input: noise(SIZE), work: SIZE }
}

pub const CASES: &[Case] = &[
    Case {
        group: "crc32c",
        name: "table (crypto)",
        requires: super::always,
        unit: Unit::Bytes,
        prepare,
        run: |d| crc32::crc32c(d) as u64,
    },
    Case {
        group: "crc32c",
        name: "raw register (file systems)",
        requires: super::always,
        unit: Unit::Bytes,
        prepare,
        run: |d| crate::crc32c::crc32c(d) as u64,
    },
    Case {
        group: "crc32c",
        name: "crc32 instruction, 3 streams",
        requires: crate::hw::sse42,
        unit: Unit::Bytes,
        prepare,
        run: |d| !crate::hw::crc32c::update(!0, d) as u64,
    },
    Case {
        group: "crc32",
        name: "table",
        requires: super::always,
        unit: Unit::Bytes,
        prepare,
        run: |d| !crc32::crc32_raw_soft(!0, d) as u64,
    },
    Case {
        group: "crc32",
        name: "PCLMULQDQ folding (guard per 4 KiB)",
        requires: crate::hw::pclmul,
        unit: Unit::Bytes,
        prepare,
        run: |d| !crate::hw::crc32::update(!0, d) as u64,
    },
    Case {
        group: "crc32",
        name: "PCLMULQDQ, 512 bytes (guard each)",
        requires: crate::hw::pclmul,
        unit: Unit::Bytes,
        prepare,
        run: |d| d.chunks(512).fold(!0, |c, p| crate::hw::crc32::update(c, p)) as u64,
    },
    Case {
        group: "crc32",
        name: "table, 512 bytes",
        requires: super::always,
        unit: Unit::Bytes,
        prepare,
        run: |d| d.chunks(512).fold(!0, |c, p| crc32::crc32_raw_soft(c, p)) as u64,
    },
];
