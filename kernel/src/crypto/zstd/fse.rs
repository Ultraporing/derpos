//! Finite State Entropy tables: built from normalized counts, read from a table description.

use super::bits::Forward;
use super::{BAD, Result};
use alloc::vec::Vec;

#[derive(Clone, Copy, Default)]
pub(super) struct Cell {
    pub(super) base: u16,
    pub(super) bits: u8,
    pub(super) symbol: u8,
}

#[derive(Clone, Default)]
pub(super) struct Fse {
    pub(super) log: u32,
    pub(super) cells: Vec<Cell>,
}

impl Fse {
    fn build(norm: &[i16], log: u32) -> Result<Fse> {
        let size = 1usize << log;
        let mut cells = alloc::vec![Cell::default(); size];
        let mut next = alloc::vec![0u32; norm.len()];
        let mut high = size - 1;
        for (s, &p) in norm.iter().enumerate() {
            if p == -1 {
                cells[high].symbol = s as u8;
                next[s] = 1;
                high = high.checked_sub(1).ok_or(BAD)?;
            } else {
                next[s] = p as u32;
            }
        }
        let (step, mask) = ((size >> 1) + (size >> 3) + 3, size - 1);
        let mut pos = 0;
        for (s, &p) in norm.iter().enumerate() {
            for _ in 0..p.max(0) {
                cells[pos].symbol = s as u8;
                pos = (pos + step) & mask;
                while pos > high {
                    pos = (pos + step) & mask;
                }
            }
        }
        if pos != 0 {
            return Err(BAD);
        }
        for cell in cells.iter_mut() {
            let s = cell.symbol as usize;
            let state = next[s];
            next[s] += 1;
            let bits = log - (31 - state.leading_zeros());
            cell.bits = bits as u8;
            cell.base = ((state << bits) as usize - size) as u16;
        }
        Ok(Fse { log, cells })
    }

    /// Reads a table description; returns the table and the bytes it took.
    pub(super) fn read(data: &[u8], max_symbol: usize, max_log: u32) -> Result<(Fse, usize)> {
        let mut r = Forward { data, bit: 0 };
        let log = r.read(4) + 5;
        if log > max_log {
            return Err(BAD);
        }
        let (mut remaining, mut threshold, mut bits) = ((1i32 << log) + 1, 1i32 << log, log + 1);
        let mut norm: Vec<i16> = Vec::new();
        let mut previous_zero = false;
        while remaining > 1 && norm.len() <= max_symbol {
            if previous_zero {
                loop {
                    let repeat = r.read(2);
                    for _ in 0..repeat {
                        norm.push(0);
                    }
                    if repeat < 3 || norm.len() > max_symbol {
                        break;
                    }
                }
                previous_zero = false;
                continue;
            }
            let max = 2 * threshold - 1 - remaining;
            let low = r.peek(bits - 1) as i32;
            let count = if low < max {
                r.bit += bits as usize - 1;
                low
            } else {
                let v = r.peek(bits) as i32;
                r.bit += bits as usize;
                if v >= threshold { v - max } else { v }
            } - 1;
            remaining -= count.abs();
            norm.push(count as i16);
            previous_zero = count == 0;
            while remaining < threshold {
                bits -= 1;
                threshold >>= 1;
            }
        }
        if remaining != 1 || norm.len() > max_symbol + 1 || r.bit > data.len() * 8 {
            return Err(BAD);
        }
        Ok((Fse::build(&norm, log)?, r.bytes_used()))
    }

    pub(super) fn predefined(norm: &[i16], log: u32) -> Result<Fse> {
        Fse::build(norm, log)
    }
}
