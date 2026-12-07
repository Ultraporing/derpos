//! Reproducible test data for comparing the fast decoders with the reference decoders: noise, text, long runs,
//! short periods (matches that overlap their own output) and mixtures of them.

use alloc::vec::Vec;

/// xorshift64*: good enough for test data, and the same on every boot.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A number below `n` (`n > 0`).
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() >> 20) as usize % n
    }
}

const WORDS: [&[u8]; 8] = [b"the ", b"kernel ", b"reads ", b"files ", b"of ", b"other ", b"systems ", b"them. "];

/// Appends `len` bytes of one random kind.
fn segment(rng: &mut Rng, out: &mut Vec<u8>, len: usize) {
    let end = out.len() + len;
    match rng.below(5) {
        0 => out.extend((0..len).map(|_| rng.next() as u8)),
        1 => {
            while out.len() < end {
                out.extend_from_slice(WORDS[rng.below(WORDS.len())]);
            }
        }
        2 => out.resize(end, rng.next() as u8),
        3 => {
            // a short period: every match is at a distance of 1 to 9 and overlaps its own output
            let period = 1 + rng.below(9);
            out.extend((0..period).map(|_| rng.next() as u8));
            while out.len() < end {
                out.push(out[out.len() - period]);
            }
        }
        _ => {
            // a copy of earlier output, so there are matches at all distances
            while out.len() < end && !out.is_empty() {
                let from = rng.below(out.len());
                let n = (1 + rng.below(300)).min(out.len() - from);
                out.extend_from_within(from..from + n);
            }
        }
    }
    out.truncate(end);
}

/// `count` inputs of up to `max_len` bytes, some of one kind, most a mixture.
pub fn corpus(seed: u64, count: usize, max_len: usize) -> Vec<Vec<u8>> {
    let mut rng = Rng(seed);
    (0..count)
        .map(|_| {
            let len = rng.below(max_len + 1);
            let mut data = Vec::new();
            while data.len() < len {
                let n = (1 + rng.below(1500)).min(len - data.len());
                segment(&mut rng, &mut data, n);
            }
            data
        })
        .collect()
}

/// A damaged copy: a few flipped bytes, or cut short.
pub fn damaged(rng: &mut Rng, data: &[u8]) -> Vec<u8> {
    let mut copy = data.to_vec();
    if copy.is_empty() {
        return copy;
    }
    if rng.below(3) == 0 {
        copy.truncate(rng.below(copy.len()));
    } else {
        for _ in 0..1 + rng.below(3) {
            let at = rng.below(copy.len());
            copy[at] ^= 1 << rng.below(8);
        }
    }
    copy
}
