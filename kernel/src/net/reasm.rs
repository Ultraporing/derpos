//! TCP receive reassembly: segments that arrive ahead of the next expected byte are kept (a few, inside the window
//! DerpOS announces) and taken in order once the gap is filled; a segment that repeats bytes already taken is cut to
//! its new part. Everything is bounded: the peer decides what it sends, not how much DerpOS keeps.

use alloc::vec::Vec;

/// The receive window announced in every segment; nothing beyond it is kept.
pub const WINDOW: u32 = 16384;
/// Most segments kept ahead of a gap.
const MAX_AHEAD: usize = 16;

#[derive(Default)]
pub struct Reassembly {
    ahead: Vec<(u32, Vec<u8>)>,
}

impl Reassembly {
    /// Takes a segment's data at `seq`. In-order bytes go to `out` and move `next` (the next expected sequence
    /// number); bytes ahead are kept for later. True if anything new was taken or kept.
    pub fn input(&mut self, next: &mut u32, seq: u32, data: &[u8], out: &mut Vec<u8>) -> bool {
        if data.is_empty() {
            return false;
        }
        let ahead = seq.wrapping_sub(*next);
        if ahead == 0 || ahead >= 1 << 31 {
            // in order, or starting before `next`: take the part not seen yet
            let seen = next.wrapping_sub(seq) as usize;
            if seen >= data.len() {
                return false;
            }
            take(next, &data[seen..], out);
            self.drain(next, out);
            true
        } else if ahead < WINDOW && self.ahead.len() < MAX_AHEAD && !self.ahead.iter().any(|(s, _)| *s == seq) {
            let room = (WINDOW - ahead) as usize;
            self.ahead.push((seq, data[..data.len().min(room)].to_vec()));
            true
        } else {
            false
        }
    }

    /// Takes kept segments that now continue the stream (or overlap its end); drops the ones fully behind it.
    fn drain(&mut self, next: &mut u32, out: &mut Vec<u8>) {
        // each round removes one kept segment, so this ends
        while let Some(i) = self.ahead.iter().position(|(seq, _)| {
            let ahead = seq.wrapping_sub(*next);
            ahead == 0 || ahead >= 1 << 31
        }) {
            let (seq, data) = self.ahead.swap_remove(i);
            let seen = next.wrapping_sub(seq) as usize;
            if seen < data.len() {
                take(next, &data[seen..], out);
            }
        }
    }
}

fn take(next: &mut u32, data: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(data);
    *next = next.wrapping_add(data.len() as u32);
}

pub fn selftest() -> bool {
    let run = |base: u32, segments: &[(u32, &[u8])]| {
        let (mut r, mut next, mut out) = (Reassembly::default(), base, Vec::new());
        for &(offset, data) in segments {
            r.input(&mut next, base.wrapping_add(offset), data, &mut out);
        }
        (out, next.wrapping_sub(base))
    };
    // in order; swapped; three in reverse across the wrap of the sequence numbers
    let a = run(100, &[(0, b"abc"), (3, b"def")]) == (b"abcdef".to_vec(), 6);
    let b = run(100, &[(3, b"def"), (0, b"abc")]) == (b"abcdef".to_vec(), 6);
    let c = run(u32::MAX - 2, &[(6, b"ghi"), (3, b"def"), (0, b"abc")]) == (b"abcdefghi".to_vec(), 9);
    // a repeat, an overlapping retransmission and a kept segment that overlaps the stream's end
    let d = run(0, &[(0, b"abc"), (0, b"abc"), (1, b"bcdE")]) == (b"abcdE".to_vec(), 5);
    let e = run(0, &[(4, b"efgh"), (0, b"abcdef")]) == (b"abcdefgh".to_vec(), 8);
    // beyond the window, and more segments ahead than kept: nothing past the gap is taken
    let f = run(0, &[(WINDOW, b"x"), (0, b"a")]) == (b"a".to_vec(), 1);
    let many: Vec<(u32, &[u8])> = (0..40u32).map(|i| (10 + 2 * i, &b"zz"[..])).collect();
    let (out, next) = run(0, &many);
    let g = out.is_empty() && next == 0;
    a && b && c && d && e && f && g
}
