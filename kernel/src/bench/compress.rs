//! Compression: LZ4, LZO and inflate, each decoder next to its straightforward reference decoder (the table shows the ratio).
//! zstd is missing: it needs a compressor or fixtures to build its input from.
use super::{Case, Prepared, Unit, text};
use crate::crypto::{inflate, lz4, lzo};

const SIZE: usize = 256 * 1024;

fn raw() -> Prepared {
    Prepared { input: text(SIZE), work: SIZE }
}

fn packed() -> Prepared {
    Prepared { input: lz4::compress_frame(&text(SIZE)).unwrap_or_default(), work: SIZE }
}

fn block() -> Prepared {
    Prepared { input: lz4::compress_block(&text(SIZE)).unwrap_or_default(), work: SIZE }
}

fn lzo_stream() -> Prepared {
    let input = lzo::testgen::fixed_stream(SIZE);
    let work = lzo::decompress(&input, 4 * SIZE).map_or(0, |v| v.len());
    Prepared { input, work }
}

fn deflated() -> Prepared {
    Prepared { input: inflate::encode::dynamic(&text(SIZE)), work: SIZE }
}

pub const CASES: &[Case] = &[
    Case {
        group: "inflate-decode",
        name: "reference",
        requires: super::always,
        unit: Unit::Bytes,
        prepare: deflated,
        run: |d| inflate::reference::inflate(d, 2 * SIZE).map_or(0, |v| v.len() as u64),
    },
    Case {
        group: "inflate-decode",
        name: "fast",
        requires: super::always,
        unit: Unit::Bytes,
        prepare: deflated,
        run: |d| inflate::inflate(d, 2 * SIZE).map_or(0, |v| v.len() as u64),
    },
    Case {
        group: "lzo-decode",
        name: "reference",
        requires: super::always,
        unit: Unit::Bytes,
        prepare: lzo_stream,
        run: |d| lzo::reference::decompress(d, 4 * SIZE).map_or(0, |v| v.len() as u64),
    },
    Case {
        group: "lzo-decode",
        name: "fast",
        requires: super::always,
        unit: Unit::Bytes,
        prepare: lzo_stream,
        run: |d| lzo::decompress(d, 4 * SIZE).map_or(0, |v| v.len() as u64),
    },
    Case {
        group: "lz4-decode",
        name: "reference",
        requires: super::always,
        unit: Unit::Bytes,
        prepare: block,
        run: |d| lz4::reference::decompress_block(d, 2 * SIZE).map_or(0, |v| v.len() as u64),
    },
    Case {
        group: "lz4-decode",
        name: "fast",
        requires: super::always,
        unit: Unit::Bytes,
        prepare: block,
        run: |d| lz4::decompress_block(d, 2 * SIZE).map_or(0, |v| v.len() as u64),
    },
    Case {
        group: "lz4",
        name: "compress",
        requires: super::always,
        unit: Unit::Bytes,
        prepare: raw,
        run: |d| lz4::compress_block(d).map_or(0, |v| v.len() as u64),
    },
    Case {
        group: "lz4",
        name: "decompress",
        requires: super::always,
        unit: Unit::Bytes,
        prepare: packed,
        run: |d| lz4::decompress_frame(d, 2 * SIZE).map_or(0, |v| v.len() as u64),
    },
];
