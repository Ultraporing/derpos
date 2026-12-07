//! LZO1X decompression (the format btrfs uses for its `compress=lzo`). The
//! structure follows the Linux kernel's lzo1x_decompress_safe: a state says
//! how the last instruction ended. Every length and distance is untrusted.

use super::Result;
use alloc::vec::Vec;

mod fast;
pub mod reference;
pub mod testgen;

const BAD: &str = "damaged LZO data";

/// Decompresses one LZO1X stream of at most `max_out` bytes.
pub fn decompress(data: &[u8], max_out: usize) -> Result<Vec<u8>> {
    fast::decompress(data, max_out)
}
