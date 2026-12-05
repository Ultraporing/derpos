//! LZ4 block and frame formats, and the xxHash32 checksum the frames use.

use super::{Result, copy_match, reserve};
use alloc::vec::Vec;

const TRUNCATED: &str = "truncated LZ4 data";
const FRAME_MAGIC: u32 = 0x184D_2204;
const SKIPPABLE_MAGIC: u32 = 0x184D_2A50; // low four bits are free
const UNCOMPRESSED: u32 = 0x8000_0000;

const P1: u32 = 0x9E37_79B1;
const P2: u32 = 0x85EB_CA77;
const P3: u32 = 0xC2B2_AE3D;
const P4: u32 = 0x27D4_EB2F;
const P5: u32 = 0x1656_67B1;

/// xxHash32 with seed 0, the only seed LZ4 frames use.
pub fn xxh32(data: &[u8]) -> u32 {
    let round = |acc: u32, lane: u32| acc.wrapping_add(lane.wrapping_mul(P2)).rotate_left(13).wrapping_mul(P1);
    let (stripes, rest) = data.as_chunks::<16>();
    let mut h = if stripes.is_empty() {
        P5
    } else {
        let mut v = [P1.wrapping_add(P2), P2, 0, 0u32.wrapping_sub(P1)];
        for stripe in stripes {
            for (acc, lane) in v.iter_mut().zip(stripe.as_chunks::<4>().0) {
                *acc = round(*acc, u32::from_le_bytes(*lane));
            }
        }
        v[0].rotate_left(1)
            .wrapping_add(v[1].rotate_left(7))
            .wrapping_add(v[2].rotate_left(12))
            .wrapping_add(v[3].rotate_left(18))
    };
    h = h.wrapping_add(data.len() as u32);
    let (words, bytes) = rest.as_chunks::<4>();
    for w in words {
        h = h.wrapping_add(u32::from_le_bytes(*w).wrapping_mul(P3)).rotate_left(17).wrapping_mul(P4);
    }
    for &b in bytes {
        h = h.wrapping_add((b as u32).wrapping_mul(P5)).rotate_left(11).wrapping_mul(P1);
    }
    h = (h ^ h >> 15).wrapping_mul(P2);
    h = (h ^ h >> 13).wrapping_mul(P3);
    h ^ h >> 16
}

/// Cuts `n` bytes off the front of `data`.
fn split<'a>(data: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (head, tail) = data.split_at_checked(n).ok_or(TRUNCATED)?;
    *data = tail;
    Ok(head)
}

fn word(data: &mut &[u8]) -> Result<u32> {
    let b = split(data, 4)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// A length nibble of 15 continues in the following bytes.
fn read_length(data: &mut &[u8], nibble: u8) -> Result<usize> {
    let mut length = nibble as usize;
    if nibble == 15 {
        loop {
            let b = split(data, 1)?[0];
            length = length.checked_add(b as usize).ok_or("LZ4 length overflow")?;
            if b != 255 {
                break;
            }
        }
    }
    Ok(length)
}

/// Appends a decoded block to `out`. Matches may reach back to `out[window..]`;
/// `out` may not grow beyond `max` bytes.
fn block_into(mut data: &[u8], out: &mut Vec<u8>, window: usize, max: usize) -> Result<()> {
    loop {
        let token = split(&mut data, 1)?[0];
        let length = read_length(&mut data, token >> 4)?;
        let literals = split(&mut data, length)?;
        reserve(out, literals.len(), max)?;
        out.extend_from_slice(literals);
        // The last sequence is only literals.
        if data.is_empty() {
            return if token & 15 == 0 { Ok(()) } else { Err(TRUNCATED) };
        }
        let offset = split(&mut data, 2)?;
        let distance = u16::from_le_bytes([offset[0], offset[1]]) as usize;
        if distance == 0 || distance > out.len() - window {
            return Err("bad LZ4 match offset");
        }
        let length = read_length(&mut data, token & 15)?.checked_add(4).ok_or("LZ4 length overflow")?;
        reserve(out, length, max)?;
        copy_match(out, distance, length);
    }
}

/// Decompresses one raw block into at most `max_out` bytes.
pub fn decompress_block(data: &[u8], max_out: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    block_into(data, &mut out, 0, max_out)?;
    Ok(out)
}

fn push_length(out: &mut Vec<u8>, length: usize) {
    if length >= 15 {
        let rest = length - 15;
        out.resize(out.len() + rest / 255, 255);
        out.push((rest % 255) as u8);
    }
}

/// `matched`: distance and length of the match after the literals, if any.
fn push_sequence(out: &mut Vec<u8>, literals: &[u8], matched: Option<(u16, usize)>) {
    let extra = matched.map_or(0, |(_, length)| length - 4);
    out.push((literals.len().min(15) << 4 | extra.min(15)) as u8);
    push_length(out, literals.len());
    out.extend_from_slice(literals);
    if let Some((distance, _)) = matched {
        out.extend_from_slice(&distance.to_le_bytes());
        push_length(out, extra);
    }
}

const HASH_BITS: u32 = 14;

fn read4(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

/// Largest possible size of a compressed block of `n` bytes.
fn block_bound(n: usize) -> usize {
    n.saturating_add(n / 255).saturating_add(16)
}

/// Compresses into one raw block (greedy, single-probe hash table).
pub fn compress_block(input: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    out.try_reserve(block_bound(input.len())).map_err(|_| "out of memory")?;
    // Position + 1 of the last occurrence of each hash; 0 = none.
    let mut table: Vec<usize> = Vec::new();
    table.try_reserve_exact(1 << HASH_BITS).map_err(|_| "out of memory")?;
    table.resize(1 << HASH_BITS, 0);

    let mut anchor = 0; // first byte not yet written
    let mut at = 0;
    let mut misses = 0usize;
    // The format requires the last match to start at least 12 bytes before the
    // end, and the last 5 bytes to be literals.
    while input.len() >= 13 && at <= input.len() - 12 {
        let sequence = read4(input, at);
        let slot = &mut table[(sequence.wrapping_mul(P1) >> (32 - HASH_BITS)) as usize];
        let previous = core::mem::replace(slot, at + 1);
        if previous == 0 || at - (previous - 1) > 0xFFFF || read4(input, previous - 1) != sequence {
            // Speed up through data that does not compress.
            misses += 1;
            at += 1 + (misses >> 6);
            continue;
        }
        let mut from = previous - 1;
        let limit = input.len() - 5;
        let mut length = 4;
        while at + length < limit && input[from + length] == input[at + length] {
            length += 1;
        }
        while at > anchor && from > 0 && input[at - 1] == input[from - 1] {
            at -= 1;
            from -= 1;
            length += 1;
        }
        push_sequence(&mut out, &input[anchor..at], Some(((at - from) as u16, length)));
        at += length;
        anchor = at;
        misses = 0;
    }
    push_sequence(&mut out, &input[anchor..], None);
    Ok(out)
}

fn append(out: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    out.try_reserve(bytes.len()).map_err(|_| "out of memory")?;
    out.extend_from_slice(bytes);
    Ok(())
}

/// Compresses into a frame with independent 64 KiB blocks, the content size
/// and a content checksum.
pub fn compress_frame(input: &[u8]) -> Result<Vec<u8>> {
    const BLOCK: usize = 64 << 10;
    let mut out = Vec::new();
    append(&mut out, &FRAME_MAGIC.to_le_bytes())?;
    // Version 1, independent blocks, content size, content checksum; 64 KiB.
    let mut descriptor = [0x6C, 0x40, 0, 0, 0, 0, 0, 0, 0, 0];
    descriptor[2..].copy_from_slice(&(input.len() as u64).to_le_bytes());
    append(&mut out, &descriptor)?;
    append(&mut out, &[(xxh32(&descriptor) >> 8) as u8])?;
    for chunk in input.chunks(BLOCK) {
        let packed = compress_block(chunk)?;
        let (size, body) = if packed.len() < chunk.len() {
            (packed.len() as u32, &packed[..])
        } else {
            (chunk.len() as u32 | UNCOMPRESSED, chunk)
        };
        append(&mut out, &size.to_le_bytes())?;
        append(&mut out, body)?;
    }
    append(&mut out, &0u32.to_le_bytes())?;
    append(&mut out, &xxh32(input).to_le_bytes())?;
    Ok(out)
}

/// Decodes the frame after its magic number and appends the content to `out`.
fn frame_into(data: &mut &[u8], out: &mut Vec<u8>, max: usize) -> Result<()> {
    let descriptor = *data;
    let head = split(data, 2)?;
    let (flags, sizes) = (head[0], head[1]);
    if flags >> 6 != 1 || flags & 2 != 0 || sizes & 0x8F != 0 || sizes >> 4 < 4 {
        return Err("unsupported LZ4 frame header");
    }
    if flags & 1 != 0 {
        return Err("LZ4 dictionaries not supported");
    }
    let independent = flags & 0x20 != 0;
    let block_checksums = flags & 0x10 != 0;
    let content_size = if flags & 8 != 0 {
        let low = word(data)? as u64;
        Some(low | (word(data)? as u64) << 32)
    } else {
        None
    };
    let length = descriptor.len() - data.len();
    if split(data, 1)?[0] != (xxh32(&descriptor[..length]) >> 8) as u8 {
        return Err("LZ4 header checksum mismatch");
    }
    let block_max = 1usize << (8 + 2 * (sizes >> 4)); // 64 KiB ..= 4 MiB
    let start = out.len();
    loop {
        let size = word(data)?;
        if size == 0 {
            break;
        }
        let stored = size & UNCOMPRESSED != 0;
        let size = (size & !UNCOMPRESSED) as usize;
        if size > block_max {
            return Err("LZ4 block too large");
        }
        let block = split(data, size)?;
        if block_checksums && word(data)? != xxh32(block) {
            return Err("LZ4 block checksum mismatch");
        }
        let limit = max.min(out.len().saturating_add(block_max));
        if stored {
            reserve(out, block.len(), limit)?;
            out.extend_from_slice(block);
        } else {
            let window = if independent { out.len() } else { start };
            block_into(block, out, window, limit)?;
        }
    }
    let content = &out[start..];
    if content_size.is_some_and(|n| n != content.len() as u64) {
        return Err("LZ4 content size mismatch");
    }
    if flags & 4 != 0 && word(data)? != xxh32(content) {
        return Err("LZ4 content checksum mismatch");
    }
    Ok(())
}

/// Decompresses a sequence of LZ4 frames; skippable frames are skipped. The
/// legacy format and dictionaries are not supported.
pub fn decompress_frame(mut data: &[u8], max_out: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let magic = word(&mut data)?;
        if magic == FRAME_MAGIC {
            frame_into(&mut data, &mut out, max_out)?;
        } else if magic & !15 == SKIPPABLE_MAGIC {
            let length = word(&mut data)? as usize;
            split(&mut data, length)?;
        } else {
            return Err("not an LZ4 frame");
        }
        if data.is_empty() {
            return Ok(out);
        }
    }
}
