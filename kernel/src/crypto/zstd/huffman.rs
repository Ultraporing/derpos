//! Huffman coded literals: the tree description (direct or FSE compressed weights) and the decoder.

use super::bits::Backward;
use super::fse::Fse;
use super::{BAD, Result};
use alloc::vec::Vec;

#[derive(Clone, Default)]
pub(super) struct Huffman {
    bits: u32,
    table: Vec<(u8, u8)>, // symbol, number of bits
}

impl Huffman {
    fn from_weights(mut weights: Vec<u8>) -> Result<Huffman> {
        let sum: u32 = weights.iter().map(|&w| if w > 0 { 1u32 << (w - 1) } else { 0 }).sum();
        if sum == 0 || weights.len() > 255 {
            return Err(BAD);
        }
        let bits = 32 - sum.leading_zeros();
        let rest = (1u32 << bits) - sum;
        if bits > 11 || !rest.is_power_of_two() {
            return Err(BAD);
        }
        weights.push((rest.trailing_zeros() + 1) as u8);
        let mut table = alloc::vec![(0u8, 0u8); 1 << bits];
        let mut pos = 0;
        for w in 1..=bits as u8 {
            for (s, &weight) in weights.iter().enumerate() {
                if weight == w {
                    let length = 1usize << (w - 1);
                    for cell in table.get_mut(pos..pos + length).ok_or(BAD)? {
                        *cell = (s as u8, (bits + 1 - w as u32) as u8);
                    }
                    pos += length;
                }
            }
        }
        if pos != table.len() {
            return Err(BAD);
        }
        Ok(Huffman { bits, table })
    }

    /// Reads a tree description; returns the table and the bytes it took.
    pub(super) fn read(data: &[u8]) -> Result<(Huffman, usize)> {
        let header = *data.first().ok_or(BAD)? as usize;
        let mut weights = Vec::new();
        let used;
        if header >= 128 {
            let n = header - 127;
            let bytes = n.div_ceil(2);
            let packed = data.get(1..1 + bytes).ok_or(BAD)?;
            for i in 0..n {
                weights.push(if i % 2 == 0 { packed[i / 2] >> 4 } else { packed[i / 2] & 15 });
            }
            used = 1 + bytes;
        } else {
            let compressed = data.get(1..1 + header).ok_or(BAD)?;
            let (fse, table_bytes) = Fse::read(compressed, 12, 6)?;
            let mut stream = Backward::new(compressed.get(table_bytes..).ok_or(BAD)?)?;
            let mut state = [stream.read(fse.log) as usize, stream.read(fse.log) as usize];
            let mut turn = 0;
            loop {
                let cell = *fse.cells.get(state[turn]).ok_or(BAD)?;
                weights.push(cell.symbol);
                if weights.len() > 255 {
                    return Err(BAD);
                }
                state[turn] = cell.base as usize + stream.read(cell.bits as u32) as usize;
                if stream.over {
                    weights.push(fse.cells.get(state[1 - turn]).ok_or(BAD)?.symbol);
                    break;
                }
                turn = 1 - turn;
            }
            used = 1 + header;
        }
        if weights.iter().any(|&w| w > 11) {
            return Err(BAD);
        }
        Ok((Huffman::from_weights(weights)?, used))
    }

    pub(super) fn decode(&self, data: &[u8], count: usize, out: &mut Vec<u8>) -> Result<()> {
        let mut stream = Backward::new(data)?;
        for _ in 0..count {
            let (symbol, bits) = self.table[stream.peek(self.bits) as usize];
            if bits as usize > stream.pos {
                return Err(BAD);
            }
            stream.pos -= bits as usize;
            out.push(symbol);
        }
        if stream.pos != 0 {
            return Err(BAD);
        }
        Ok(())
    }
}
