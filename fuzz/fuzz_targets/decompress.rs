//! Compressed data from disks and downloads is hostile input: every decompressor must return an error instead of
//! panicking, and never produce more than `max_out` bytes.
#![no_main]

use derpos_fuzz::crypto::{inflate, lz4, lzo, zstd};
use libfuzzer_sys::fuzz_target;

const MAX_OUT: usize = 1 << 20;

fuzz_target!(|data: &[u8]| {
    let Some((&which, data)) = data.split_first() else { return };
    let out = match which % 7 {
        0 => inflate::inflate(data, MAX_OUT),
        1 => inflate::zlib_decompress(data, MAX_OUT),
        2 => inflate::gzip_decompress(data, MAX_OUT),
        3 => zstd::decompress(data, MAX_OUT),
        4 => lz4::decompress_block(data, MAX_OUT),
        5 => lz4::decompress_frame(data, MAX_OUT),
        _ => lzo::decompress(data, MAX_OUT),
    };
    if let Ok(out) = out {
        assert!(out.len() <= MAX_OUT);
    }
});
