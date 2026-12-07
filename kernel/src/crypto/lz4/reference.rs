//! The straightforward block decoder (one checked byte or slice at a time). The fast decoder in `fast.rs` is
//! compared against it by the self test and the benchmark.

use super::{Result, TRUNCATED, read_length, split};
use crate::crypto::{copy_match, reserve};
use alloc::vec::Vec;

/// Decompresses one raw block into at most `max_out` bytes.
pub fn decompress_block(mut data: &[u8], max_out: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let token = split(&mut data, 1)?[0];
        let length = read_length(&mut data, token >> 4)?;
        let literals = split(&mut data, length)?;
        reserve(&mut out, literals.len(), max_out)?;
        out.extend_from_slice(literals);
        // The last sequence is only literals.
        if data.is_empty() {
            return if token & 15 == 0 { Ok(out) } else { Err(TRUNCATED) };
        }
        let offset = split(&mut data, 2)?;
        let distance = u16::from_le_bytes([offset[0], offset[1]]) as usize;
        if distance == 0 || distance > out.len() {
            return Err("bad LZ4 match offset");
        }
        let length = read_length(&mut data, token & 15)?.checked_add(4).ok_or("LZ4 length overflow")?;
        reserve(&mut out, length, max_out)?;
        copy_match(&mut out, distance, length);
    }
}
