//! The fast block decoder. Literals and matches are copied in whole words: the output buffer has slack after the
//! last byte (see `output.rs`), so the room is checked once per sequence, and a short literal run is a single
//! 16-byte copy that may write past its end. Every length and offset still comes from untrusted data and is checked.

use super::{Result, TRUNCATED};
use crate::crypto::output::{Output, copy_back};
use alloc::vec::Vec;

/// A literal run copies 16 bytes and a match 8 bytes more than its length.
const SLACK: usize = 16;

/// Adds the continuation bytes of a length whose nibble was 15.
fn extend(data: &[u8], ip: &mut usize, mut length: usize) -> Result<usize> {
    loop {
        let b = *data.get(*ip).ok_or(TRUNCATED)?;
        *ip += 1;
        length = length.checked_add(b as usize).ok_or("LZ4 length overflow")?;
        if b != 255 {
            return Ok(length);
        }
    }
}

/// Appends a decoded block to `out`. Matches may reach back to `out[window..]`; `out` may not grow beyond `max`
/// bytes.
pub fn block_into(data: &[u8], out: &mut Vec<u8>, window: usize, max: usize) -> Result<()> {
    let mut o = Output::new(core::mem::take(out), max, SLACK, data.len().saturating_mul(4));
    let result = decode(data, &mut o, window);
    *out = o.finish();
    result
}

fn decode(data: &[u8], o: &mut Output, window: usize) -> Result<()> {
    let (mut ip, mut pos, max) = (0, o.pos, o.max());
    loop {
        let token = *data.get(ip).ok_or(TRUNCATED)?;
        ip += 1;
        // The common sequence: short literals and match, 18 bytes of input to look at, room in the output.
        if token < 0xF0 && token & 15 != 15 && pos + 48 <= o.buf.len() {
            let (literals, matched) = ((token >> 4) as usize, (token & 15) as usize + 4);
            if let Some(input) = data.get(ip..).and_then(|s| s.first_chunk::<18>())
                && let distance = u16::from_le_bytes([input[literals], input[literals + 1]]) as usize
                && distance != 0
                && distance <= pos + literals - window
                && literals + matched <= max.saturating_sub(pos)
            {
                let buf = &mut o.buf[..];
                buf[pos..pos + 16].copy_from_slice(&input[..16]);
                pos += literals;
                copy_back(buf, pos, distance, matched);
                pos += matched;
                ip += literals + 2;
                continue;
            }
        }
        let mut length = (token >> 4) as usize;
        if length == 15 {
            length = extend(data, &mut ip, 15)?;
        }
        let literals_end = ip.checked_add(length).filter(|&e| e <= data.len()).ok_or(TRUNCATED)?;
        let literals = ip;
        ip = literals_end;
        // The last sequence is only literals.
        let last = ip == data.len();
        let (mut distance, mut matched) = (0, 0);
        if last {
            if token & 15 != 0 {
                return Err(TRUNCATED);
            }
        } else {
            let offset = data.get(ip..).and_then(|s| s.first_chunk::<2>()).ok_or(TRUNCATED)?;
            ip += 2;
            distance = u16::from_le_bytes(*offset) as usize;
            if distance == 0 || distance > pos + length - window {
                return Err("bad LZ4 match offset");
            }
            matched = (token & 15) as usize;
            if matched == 15 {
                matched = extend(data, &mut ip, 15)?;
            }
            matched = matched.checked_add(4).ok_or("LZ4 length overflow")?;
        }
        if length.saturating_add(matched) > max.saturating_sub(pos) {
            return Err("output too large");
        }
        let need = length + matched + SLACK;
        if pos + need > o.buf.len() {
            o.pos = pos;
            o.ensure(need)?;
        }
        let buf = &mut o.buf[..];
        match (data.get(literals..).and_then(|s| s.first_chunk::<16>()), buf[pos..].first_chunk_mut::<16>()) {
            (Some(src), Some(wide)) if length <= 16 => *wide = *src,
            _ => buf[pos..pos + length].copy_from_slice(&data[literals..literals_end]),
        }
        pos += length;
        if last {
            o.pos = pos;
            return Ok(());
        }
        copy_back(buf, pos, distance, matched);
        pos += matched;
    }
}
