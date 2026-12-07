//! The fast LZO1X decoder: the same state machine as `reference.rs`, but literals and matches are copied in whole
//! words into the slack of the output buffer (see `output.rs`) and the room is checked once per copy.

use super::BAD;
use crate::crypto::Result;
use crate::crypto::output::{Output, copy_back};
use alloc::vec::Vec;

/// A literal run copies 16 bytes and a match 16 bytes more than its length.
const SLACK: usize = 16;

fn byte(data: &[u8], at: &mut usize) -> Result<usize> {
    let b = *data.get(*at).ok_or(BAD)?;
    *at += 1;
    Ok(b as usize)
}

/// Two bytes, little endian.
fn short(data: &[u8], at: &mut usize) -> Result<usize> {
    let b = data.get(*at..).and_then(|s| s.first_chunk::<2>()).ok_or(BAD)?;
    *at += 2;
    Ok(u16::from_le_bytes(*b) as usize)
}

/// Adds the zero-byte run extension of a length: 255 per zero, then the last byte.
fn extend(data: &[u8], at: &mut usize, base: usize) -> Result<usize> {
    let mut length = base;
    loop {
        let b = byte(data, at)?;
        if b != 0 {
            return length.checked_add(b).ok_or(BAD);
        }
        length = length.checked_add(255).ok_or(BAD)?;
        if length > 1 << 24 {
            return Err(BAD);
        }
    }
}

#[inline(always)]
fn literals(data: &[u8], at: &mut usize, o: &mut Output, n: usize) -> Result<()> {
    let end = at.checked_add(n).filter(|&e| e <= data.len()).ok_or(BAD)?;
    if n > o.max().saturating_sub(o.pos) {
        return Err("output too large");
    }
    o.ensure(n + SLACK)?;
    let pos = o.pos;
    match (data.get(*at..).and_then(|s| s.first_chunk::<16>()), o.buf[pos..].first_chunk_mut::<16>()) {
        (Some(src), Some(wide)) if n <= 16 => *wide = *src,
        _ => o.buf[pos..pos + n].copy_from_slice(&data[*at..end]),
    }
    o.pos += n;
    *at = end;
    Ok(())
}

#[inline(always)]
fn copy(o: &mut Output, distance: usize, length: usize) -> Result<()> {
    if distance == 0 || distance > o.pos {
        return Err(BAD);
    }
    if length > o.max().saturating_sub(o.pos) {
        return Err("output too large");
    }
    o.ensure(length + SLACK)?;
    copy_back(&mut o.buf, o.pos, distance, length);
    o.pos += length;
    Ok(())
}

/// Decompresses one LZO1X stream of at most `max_out` bytes.
pub fn decompress(data: &[u8], max_out: usize) -> Result<Vec<u8>> {
    let mut o = Output::new(Vec::new(), max_out, SLACK, data.len().saturating_mul(4));
    decode(data, &mut o)?;
    Ok(o.finish())
}

fn decode(data: &[u8], o: &mut Output) -> Result<()> {
    let mut at = 0;
    let mut state = 0; // 0: after a match, 1 to 3: it carried that many literals, 4: after a literal run
    if *data.first().ok_or(BAD)? > 17 {
        let n = data[0] as usize - 17;
        at = 1;
        literals(data, &mut at, o, n)?;
        state = if n < 4 { n } else { 4 };
    }
    loop {
        let t = byte(data, &mut at)?;
        let (distance, length, trailing);
        if t >= 64 {
            distance = ((t >> 2) & 7) + (byte(data, &mut at)? << 3) + 1;
            length = (t >> 5) + 1;
            trailing = t & 3;
        } else if t >= 32 {
            let length_base = t & 31;
            let l = if length_base == 0 { extend(data, &mut at, 31)? } else { length_base };
            let next = short(data, &mut at)?;
            distance = (next >> 2) + 1;
            length = l + 2;
            trailing = next & 3;
        } else if t >= 16 {
            let high = (t & 8) << 11;
            let length_base = t & 7;
            let l = if length_base == 0 { extend(data, &mut at, 7)? } else { length_base };
            let next = short(data, &mut at)?;
            let d = high + (next >> 2);
            if d == 0 {
                return Ok(()); // the end marker
            }
            distance = d + 0x4000;
            length = l + 2;
            trailing = next & 3;
        } else if state == 0 {
            let n = if t == 0 { extend(data, &mut at, 15)? } else { t } + 3;
            literals(data, &mut at, o, n)?;
            state = 4;
            continue;
        } else if state < 4 {
            distance = (t >> 2) + (byte(data, &mut at)? << 2) + 1;
            length = 2;
            trailing = t & 3;
        } else {
            distance = (t >> 2) + (byte(data, &mut at)? << 2) + 0x801;
            length = 3;
            trailing = t & 3;
        }
        copy(o, distance, length)?;
        if trailing != 0 {
            literals(data, &mut at, o, trailing)?;
        }
        state = trailing;
    }
}
