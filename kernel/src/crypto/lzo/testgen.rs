//! Valid LZO1X streams made of random instructions, for the self test and the benchmark (there is no LZO
//! compressor here). Every kind of instruction, every state and every distance range comes up; the content of the
//! literals is random.

use crate::crypto::sample::Rng;
use alloc::vec::Vec;

/// The zero-byte run extension of a length: `rest >= 1` more than the base.
fn extend(out: &mut Vec<u8>, rest: usize) {
    out.resize(out.len() + (rest - 1) / 255, 0);
    out.push(((rest - 1) % 255 + 1) as u8);
}

fn literals(rng: &mut Rng, out: &mut Vec<u8>, n: usize) {
    out.extend((0..n).map(|_| rng.next() as u8));
}

/// A match length: mostly short, sometimes long.
fn match_length(rng: &mut Rng) -> usize {
    3 + if rng.below(8) == 0 { rng.below(1000) } else { rng.below(30) }
}

/// A distance of at most `limit` (at least 1): often tiny, so matches overlap their own output.
fn distance(rng: &mut Rng, low: usize, limit: usize) -> usize {
    if rng.below(4) == 0 && low <= 9 { 1 + rng.below(9.min(limit)) } else { low + rng.below(limit - low + 1) }
}

/// The same stream on every call, for the benchmark.
pub fn fixed_stream(target: usize) -> Vec<u8> {
    stream(&mut Rng(0x4C5A_4F01), target)
}

/// A stream that decodes to about `target` bytes.
pub fn stream(rng: &mut Rng, target: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut size = 0;
    let mut state = 0; // as in the decoder: 0 after a match, 1 to 3 trailing literals of a match, 4 after a run
    if rng.below(3) == 0 {
        let n = 1 + rng.below(100);
        out.push((17 + n) as u8);
        literals(rng, &mut out, n);
        size = n;
        state = n.min(4);
    }
    while size < target {
        let choice = rng.below(10);
        if state == 0 && (choice < 3 || size == 0) {
            let n = if rng.below(4) == 0 { 19 + rng.below(600) } else { 4 + rng.below(15) };
            if n <= 18 {
                out.push((n - 3) as u8);
            } else {
                out.push(0);
                extend(&mut out, n - 18);
            }
            literals(rng, &mut out, n);
            size += n;
            state = 4;
            continue;
        }
        let tail = rng.below(4);
        let length;
        match choice {
            3 | 4 | 5 => {
                length = 3 + rng.below(6);
                let d = distance(rng, 1, size.min(2048));
                out.push((((length - 1) << 5) | (((d - 1) & 7) << 2) | tail) as u8);
                out.push(((d - 1) >> 3) as u8);
            }
            6 | 7 => {
                length = match_length(rng);
                let d = distance(rng, 1, size.min(16384));
                if length - 2 <= 31 {
                    out.push(32 | (length - 2) as u8);
                } else {
                    out.push(32);
                    extend(&mut out, length - 2 - 31);
                }
                out.extend_from_slice(&(((d - 1) << 2 | tail) as u16).to_le_bytes());
            }
            8 if size > 0x4000 => {
                length = match_length(rng);
                let d = distance(rng, 0x4001, size.min(0x4000 + 0x7FFF)) - 0x4000;
                if length - 2 <= 7 {
                    out.push(16 | ((d >> 14) << 3) as u8 | (length - 2) as u8);
                } else {
                    out.push(16 | ((d >> 14) << 3) as u8);
                    extend(&mut out, length - 2 - 7);
                }
                out.extend_from_slice(&(((d & 0x3FFF) << 2 | tail) as u16).to_le_bytes());
            }
            _ if state == 4 && size >= 0x801 + 1023 => {
                length = 3;
                let v = rng.below(1024);
                out.push((((v & 3) << 2) | tail) as u8);
                out.push((v >> 2) as u8);
            }
            _ if (1..4).contains(&state) => {
                length = 2;
                let d = distance(rng, 1, size.min(1024));
                out.push(((((d - 1) & 3) << 2) | tail) as u8);
                out.push(((d - 1) >> 2) as u8);
            }
            _ => {
                length = 3 + rng.below(6);
                let d = distance(rng, 1, size.min(2048));
                out.push((((length - 1) << 5) | (((d - 1) & 7) << 2) | tail) as u8);
                out.push(((d - 1) >> 3) as u8);
            }
        }
        literals(rng, &mut out, tail);
        size += length + tail;
        state = tail;
    }
    out.extend_from_slice(&[0x11, 0, 0]);
    out
}
