//! LZO1X decompression (the format btrfs uses for its `compress=lzo`). The
//! structure follows the Linux kernel's lzo1x_decompress_safe: a state says
//! how the last instruction ended. Every length and distance is untrusted.

use super::Result;
use alloc::vec::Vec;

const BAD: &str = "damaged LZO data";

fn byte(data: &[u8], at: &mut usize) -> Result<usize> {
    let b = *data.get(*at).ok_or(BAD)?;
    *at += 1;
    Ok(b as usize)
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

fn literals(data: &[u8], at: &mut usize, out: &mut Vec<u8>, n: usize, max: usize) -> Result<()> {
    let bytes = data.get(*at..*at + n).ok_or(BAD)?;
    if n > max.saturating_sub(out.len()) {
        return Err("output too large");
    }
    out.extend_from_slice(bytes);
    *at += n;
    Ok(())
}

fn copy(out: &mut Vec<u8>, distance: usize, length: usize, max: usize) -> Result<()> {
    if distance == 0 || distance > out.len() {
        return Err(BAD);
    }
    if length > max.saturating_sub(out.len()) {
        return Err("output too large");
    }
    for _ in 0..length {
        out.push(out[out.len() - distance]);
    }
    Ok(())
}

/// Decompresses one LZO1X stream of at most `max_out` bytes.
pub fn decompress(data: &[u8], max_out: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut at = 0;
    let mut state = 0; // 0: after a match, 1 to 3: it carried that many literals, 4: after a literal run
    if *data.first().ok_or(BAD)? > 17 {
        let n = data[0] as usize - 17;
        at = 1;
        literals(data, &mut at, &mut out, n, max_out)?;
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
            let next = byte(data, &mut at)? | byte(data, &mut at)? << 8;
            distance = (next >> 2) + 1;
            length = l + 2;
            trailing = next & 3;
        } else if t >= 16 {
            let high = (t & 8) << 11;
            let length_base = t & 7;
            let l = if length_base == 0 { extend(data, &mut at, 7)? } else { length_base };
            let next = byte(data, &mut at)? | byte(data, &mut at)? << 8;
            let d = high + (next >> 2);
            if d == 0 {
                return Ok(out); // the end marker
            }
            distance = d + 0x4000;
            length = l + 2;
            trailing = next & 3;
        } else if state == 0 {
            let n = if t == 0 { extend(data, &mut at, 15)? } else { t } + 3;
            literals(data, &mut at, &mut out, n, max_out)?;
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
        copy(&mut out, distance, length, max_out)?;
        literals(data, &mut at, &mut out, trailing, max_out)?;
        state = trailing;
    }
}
