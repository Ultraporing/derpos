//! The output buffer of the fast decoders. It is kept longer than what has been written: the bytes after `pos`
//! are zero slack, so a decoder can copy whole words past the end of a literal run or match without checking the
//! room again. `finish` cuts the slack off. `max` bounds the real output, never the slack.

use super::Result;
use alloc::vec::Vec;

pub(super) struct Output {
    pub buf: Vec<u8>,
    /// Number of bytes written (the end of the real output).
    pub pos: usize,
    max: usize,
    slack: usize,
    hint: usize,
    /// `pos` when the decoder started.
    origin: usize,
}

impl Output {
    /// Continues after the bytes of `out`. `slack` is the most a decoder writes beyond `pos` in one step. `hint` is
    /// a guess of the size of the output (a multiple of the input size): the first growth goes that far at once,
    /// which saves the copies of repeated doubling.
    pub fn new(out: Vec<u8>, max: usize, slack: usize, hint: usize) -> Self {
        Output { pos: out.len(), origin: out.len(), buf: out, max, slack, hint: hint.max(256) }
    }

    /// The most bytes the output may have.
    pub fn max(&self) -> usize {
        self.max
    }

    /// Makes `extra` bytes after `pos` writable (the caller has checked `room`). The buffer doubles, so growing is
    /// cheap in total; it never gets longer than `max` plus the slack.
    #[inline(always)]
    pub fn ensure(&mut self, extra: usize) -> Result<()> {
        match self.pos.checked_add(extra) {
            Some(need) if need <= self.buf.len() => Ok(()),
            _ => self.grow(extra),
        }
    }

    #[cold]
    #[inline(never)]
    fn grow(&mut self, extra: usize) -> Result<()> {
        let need = self.pos.checked_add(extra).ok_or("output too large")?;
        let cap = self.max.saturating_add(self.slack);
        if need > cap {
            return Err("output too large");
        }
        let first = self.pos.saturating_add(self.hint).saturating_add(self.slack).min(cap);
        // Geometric in what this decoder has produced (not in what `out` held before it), so decoding a frame
        // block by block does not grow the whole buffer for every block.
        let produced = self.pos - self.origin;
        let doubled = need.max(self.pos.saturating_add(produced)).min(cap);
        // The guess may be too generous for the heap that is left: settle for less, down to what is needed.
        for len in [doubled.max(first), doubled, need] {
            if self.buf.try_reserve(len - self.buf.len()).is_ok() {
                self.buf.resize(len, 0);
                return Ok(());
            }
        }
        Err("out of memory")
    }

    pub fn finish(mut self) -> Vec<u8> {
        self.buf.truncate(self.pos);
        self.buf
    }
}

/// Moves `N` bytes within `buf` as loads and stores (a `copy_within` would call `memmove`). The caller has checked
/// that both ranges lie inside `buf`; if not, nothing is copied.
#[inline(always)]
pub(super) fn copy_chunk<const N: usize>(buf: &mut [u8], from: usize, to: usize) {
    if from < to && to <= buf.len().wrapping_sub(N) {
        buf.copy_within(from..from.wrapping_add(N), to);
    }
}

/// Appends `length` bytes starting `distance` back; the ranges may overlap. Needs `0 < distance <= op` and 16 bytes
/// of slack after `op + length`. Distances of 8 and more move whole words.
pub(super) fn copy_back(buf: &mut [u8], op: usize, distance: usize, length: usize) {
    let from = op - distance;
    if distance >= 16 {
        copy_chunk::<16>(buf, from, op);
        if length <= 16 {
            return;
        }
        if length <= 32 {
            copy_chunk::<16>(buf, from + 16, op + 16);
            return;
        }
        if length > 256 && distance >= length {
            buf.copy_within(from..from + length, op);
            return;
        }
        for i in (16..length).step_by(16) {
            copy_chunk::<16>(buf, from.wrapping_add(i), op.wrapping_add(i));
        }
    } else if distance >= 8 {
        for i in (0..length).step_by(8) {
            copy_chunk::<8>(buf, from.wrapping_add(i), op.wrapping_add(i));
        }
    } else if distance == 1 {
        let byte = buf[from];
        buf[op..op + length].fill(byte);
    } else {
        // A short period: the first `step` bytes (a multiple of the distance, at least 16) go one by one, the
        // rest repeats with that longer period in 16-byte pieces.
        let step = 16usize.next_multiple_of(distance);
        for i in 0..length.min(step) {
            buf[op + i] = buf[from + i];
        }
        for i in (step..length).step_by(16) {
            copy_chunk::<16>(buf, (op + i).wrapping_sub(step), op + i);
        }
    }
}
