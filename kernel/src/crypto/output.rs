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
}

impl Output {
    /// Continues after the bytes of `out`. `slack` is the most a decoder writes beyond `pos` in one step.
    pub fn new(out: Vec<u8>, max: usize, slack: usize) -> Self {
        Output { pos: out.len(), buf: out, max, slack }
    }

    /// The most bytes the output may have.
    pub fn max(&self) -> usize {
        self.max
    }

    /// Makes `extra` bytes after `pos` writable (the caller has checked `room`). The buffer doubles, so growing is
    /// cheap in total; it never gets longer than `max` plus the slack.
    pub fn ensure(&mut self, extra: usize) -> Result<()> {
        let need = self.pos.checked_add(extra).ok_or("output too large")?;
        if need <= self.buf.len() {
            return Ok(());
        }
        let cap = self.max.saturating_add(self.slack);
        if need > cap {
            return Err("output too large");
        }
        let len = need.max(self.buf.len().saturating_mul(2)).max(1 << 19).min(cap);
        self.buf.try_reserve(len - self.buf.len()).map_err(|_| "out of memory")?;
        self.buf.resize(len, 0);
        Ok(())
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
        if length <= 16 {
            copy_chunk::<16>(buf, from, op);
            return;
        }
        if length > 64 && distance >= length {
            buf.copy_within(from..from + length, op);
            return;
        }
        for i in (0..length).step_by(16) {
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
        for i in 0..length {
            buf[op + i] = buf[from + i];
        }
    }
}
