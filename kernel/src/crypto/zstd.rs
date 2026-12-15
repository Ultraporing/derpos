//! Zstandard decompression (RFC 8878): frames with raw, RLE and compressed
//! blocks, Huffman and FSE entropy coding. No dictionaries; the content
//! checksum is skipped. Every size and index in the data is untrusted.

mod bits;
mod fse;
mod huffman;

use super::Result;
use alloc::vec::Vec;
use bits::Backward;
use fse::{Cell, Fse};
use huffman::Huffman;

const BAD: &str = "damaged zstd data";
const MAGIC: u32 = 0xFD2F_B528;
const SKIPPABLE: u32 = 0x184D_2A50;
const MAX_BLOCK: usize = 128 * 1024;

const LL_DEFAULT: [i16; 36] =
    [4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 1, 1, 1, 1, 1, -1, -1, -1, -1];
const ML_DEFAULT: [i16; 53] = [
    1, 4, 3, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1, -1, -1,
];
const OF_DEFAULT: [i16; 29] =
    [1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1];

const LL_BASE: [u32; 36] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 18, 20, 22, 24, 28, 32, 40, 48, 64, 128, 256, 512, 1024,
    2048, 4096, 8192, 16384, 32768, 65536,
];
const LL_BITS: [u8; 36] =
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
const ML_BASE: [u32; 53] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32,
    33, 34, 35, 37, 39, 41, 43, 47, 51, 59, 67, 83, 99, 131, 259, 515, 1027, 2051, 4099, 8195, 16387, 32771, 65539,
];
const ML_BITS: [u8; 53] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2,
    3, 3, 4, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
];

struct Decoder {
    out: Vec<u8>,
    max_out: usize,
    huffman: Option<Huffman>,
    tables: [Option<Fse>; 3], // literal lengths, offsets, match lengths
    repeat: [usize; 3],
}

impl Decoder {
    fn literals<'a>(&mut self, block: &'a [u8]) -> Result<(Vec<u8>, &'a [u8])> {
        let b0 = *block.first().ok_or(BAD)?;
        let kind = b0 & 3;
        let format = (b0 >> 2) & 3;
        if kind < 2 {
            let (size, header) = match format {
                0 | 2 => ((b0 >> 3) as usize, 1),
                1 => (((b0 >> 4) as usize) | (*block.get(1).ok_or(BAD)? as usize) << 4, 2),
                _ => (
                    ((b0 >> 4) as usize)
                        | (*block.get(1).ok_or(BAD)? as usize) << 4
                        | (*block.get(2).ok_or(BAD)? as usize) << 12,
                    3,
                ),
            };
            if size > MAX_BLOCK {
                return Err(BAD);
            }
            if kind == 0 {
                let data = block.get(header..header + size).ok_or(BAD)?;
                return Ok((data.to_vec(), &block[header + size..]));
            }
            let byte = *block.get(header).ok_or(BAD)?;
            return Ok((alloc::vec![byte; size], &block[header + 1..]));
        }
        let (header, streams, width) = match format {
            0 => (3, 1, 10),
            1 => (3, 4, 10),
            2 => (4, 4, 14),
            _ => (5, 4, 18),
        };
        let mut v = 0u64;
        for i in 0..header {
            v |= (*block.get(i).ok_or(BAD)? as u64) << (8 * i);
        }
        let v = v >> 4;
        let (size, compressed) = ((v & ((1 << width) - 1)) as usize, ((v >> width) & ((1 << width) - 1)) as usize);
        if size > MAX_BLOCK {
            return Err(BAD);
        }
        let section = block.get(header..header + compressed).ok_or(BAD)?;
        let rest = &block[header + compressed..];
        let mut body = section;
        if kind == 2 {
            let (tree, used) = Huffman::read(body)?;
            self.huffman = Some(tree);
            body = &body[used..];
        }
        let tree = self.huffman.as_ref().ok_or(BAD)?;
        let mut out = Vec::with_capacity(size);
        if streams == 1 {
            tree.decode(body, size, &mut out)?;
        } else {
            let jump = body.get(..6).ok_or(BAD)?;
            let lengths = [
                u16::from_le_bytes([jump[0], jump[1]]) as usize,
                u16::from_le_bytes([jump[2], jump[3]]) as usize,
                u16::from_le_bytes([jump[4], jump[5]]) as usize,
            ];
            let data = &body[6..];
            let last = data.len().checked_sub(lengths.iter().sum()).ok_or(BAD)?;
            let each = size.div_ceil(4);
            let mut at = 0;
            for (i, length) in lengths.iter().chain([&last]).enumerate() {
                let count = if i < 3 { each } else { size.checked_sub(3 * each).ok_or(BAD)? };
                tree.decode(data.get(at..at + length).ok_or(BAD)?, count, &mut out)?;
                at += length;
            }
        }
        Ok((out, rest))
    }

    fn table(
        &mut self,
        which: usize,
        mode: u8,
        data: &mut &[u8],
        max_symbol: usize,
        max_log: u32,
        default: &[i16],
        default_log: u32,
    ) -> Result<()> {
        match mode {
            0 => self.tables[which] = Some(Fse::predefined(default, default_log)?),
            1 => {
                let symbol = *data.first().ok_or(BAD)?;
                if symbol as usize > max_symbol {
                    return Err(BAD);
                }
                let mut cells = alloc::vec![Cell::default(); 1];
                cells[0].symbol = symbol;
                self.tables[which] = Some(Fse { log: 0, cells });
                *data = &data[1..];
            }
            2 => {
                let (fse, used) = Fse::read(data, max_symbol, max_log)?;
                self.tables[which] = Some(fse);
                *data = &data[used..];
            }
            _ => {
                if self.tables[which].is_none() {
                    return Err(BAD);
                }
            }
        }
        Ok(())
    }

    fn compressed_block(&mut self, block: &[u8]) -> Result<()> {
        let (literals, mut rest) = self.literals(block)?;
        let first = *rest.first().ok_or(BAD)?;
        let (count, header) = if first < 128 {
            (first as usize, 1)
        } else if first < 255 {
            ((((first as usize) - 128) << 8) + *rest.get(1).ok_or(BAD)? as usize, 2)
        } else {
            (*rest.get(1).ok_or(BAD)? as usize + ((*rest.get(2).ok_or(BAD)? as usize) << 8) + 0x7F00, 3)
        };
        rest = &rest[header..];
        let mut used = 0;
        if count == 0 {
            return self.push(&literals);
        }
        let modes = *rest.first().ok_or(BAD)?;
        rest = &rest[1..];
        self.table(0, modes >> 6, &mut rest, 35, 9, &LL_DEFAULT, 6)?;
        self.table(1, (modes >> 4) & 3, &mut rest, 31, 8, &OF_DEFAULT, 5)?;
        self.table(2, (modes >> 2) & 3, &mut rest, 52, 9, &ML_DEFAULT, 6)?;
        let (ll, of, ml) = (
            self.tables[0].clone().ok_or(BAD)?,
            self.tables[1].clone().ok_or(BAD)?,
            self.tables[2].clone().ok_or(BAD)?,
        );
        let mut stream = Backward::new(rest)?;
        let mut state = [stream.read(ll.log) as usize, stream.read(of.log) as usize, stream.read(ml.log) as usize];
        for i in 0..count {
            let (lc, oc, mc) = (
                *ll.cells.get(state[0]).ok_or(BAD)?,
                *of.cells.get(state[1]).ok_or(BAD)?,
                *ml.cells.get(state[2]).ok_or(BAD)?,
            );
            let (ls, os, ms) = (lc.symbol as usize, oc.symbol as u32, mc.symbol as usize);
            if os > 31 || ls > 35 || ms > 52 {
                return Err(BAD);
            }
            let value = (1u64 << os) + stream.read(os);
            let match_length = ML_BASE[ms] as usize + stream.read(ML_BITS[ms] as u32) as usize;
            let literal_length = LL_BASE[ls] as usize + stream.read(LL_BITS[ls] as u32) as usize;
            let offset = if value > 3 {
                let offset = (value - 3) as usize;
                self.repeat = [offset, self.repeat[0], self.repeat[1]];
                offset
            } else {
                let mut index = value as usize;
                if literal_length == 0 {
                    index += 1;
                }
                let offset = match index {
                    1 => self.repeat[0],
                    2 => {
                        self.repeat.swap(0, 1);
                        self.repeat[0]
                    }
                    3 => {
                        let o = self.repeat[2];
                        self.repeat = [o, self.repeat[0], self.repeat[1]];
                        o
                    }
                    _ => {
                        let o = self.repeat[0].checked_sub(1).ok_or(BAD)?;
                        self.repeat = [o, self.repeat[0], self.repeat[1]];
                        o
                    }
                };
                if offset == 0 {
                    return Err(BAD);
                }
                offset
            };
            let lits = literals.get(used..used + literal_length).ok_or(BAD)?;
            used += literal_length;
            self.push(lits)?;
            if offset > self.out.len() || self.out.len() + match_length > self.max_out {
                return Err(if offset > self.out.len() { BAD } else { "output too large" });
            }
            self.out.reserve(match_length);
            super::copy_match(&mut self.out, offset, match_length);
            if i + 1 < count {
                state[0] = lc.base as usize + stream.read(lc.bits as u32) as usize;
                state[2] = mc.base as usize + stream.read(mc.bits as u32) as usize;
                state[1] = oc.base as usize + stream.read(oc.bits as u32) as usize;
            }
        }
        if stream.over || stream.pos != 0 {
            return Err(BAD);
        }
        self.push(literals.get(used..).ok_or(BAD)?)
    }

    fn push(&mut self, data: &[u8]) -> Result<()> {
        if data.len() > self.max_out.saturating_sub(self.out.len()) {
            return Err("output too large");
        }
        self.out.try_reserve(data.len()).map_err(|_| "out of memory")?;
        self.out.extend_from_slice(data);
        Ok(())
    }
}

/// Decompresses one or more zstd frames (skippable frames are skipped).
pub fn decompress(mut data: &[u8], max_out: usize) -> Result<Vec<u8>> {
    let mut d = Decoder { out: Vec::new(), max_out, huffman: None, tables: [None, None, None], repeat: [1, 4, 8] };
    // the zero padding btrfs adds to its extents is not a frame
    while !data.is_empty() && !(data.iter().all(|&b| b == 0) && !d.out.is_empty()) {
        let magic = u32::from_le_bytes(data.get(..4).ok_or(BAD)?.try_into().unwrap());
        if magic & 0xFFFF_FFF0 == SKIPPABLE {
            let size = u32::from_le_bytes(data.get(4..8).ok_or(BAD)?.try_into().unwrap()) as usize;
            data = data.get(8 + size..).ok_or(BAD)?;
            continue;
        }
        if magic != MAGIC {
            return Err("not zstd data");
        }
        let descriptor = *data.get(4).ok_or(BAD)?;
        let (single, checksum, dictionary) =
            (descriptor & 0x20 != 0, descriptor & 4 != 0, [0, 1, 2, 4][(descriptor & 3) as usize]);
        let content = [if single { 1 } else { 0 }, 2, 4, 8][(descriptor >> 6) as usize];
        if dictionary != 0 {
            return Err("zstd dictionaries are not supported");
        }
        let mut at = 5 + if single { 0 } else { 1 } + content;
        d.huffman = None;
        d.tables = [None, None, None];
        d.repeat = [1, 4, 8];
        loop {
            let h = data.get(at..at + 3).ok_or(BAD)?;
            let header = h[0] as usize | (h[1] as usize) << 8 | (h[2] as usize) << 16;
            at += 3;
            let (last, kind, size) = (header & 1 != 0, (header >> 1) & 3, header >> 3);
            match kind {
                0 => {
                    d.push(data.get(at..at + size).ok_or(BAD)?)?;
                    at += size;
                }
                1 => {
                    let byte = *data.get(at).ok_or(BAD)?;
                    if size > MAX_BLOCK || size > max_out.saturating_sub(d.out.len()) {
                        return Err("output too large");
                    }
                    d.out.resize(d.out.len() + size, byte);
                    at += 1;
                }
                2 => {
                    if size > MAX_BLOCK {
                        return Err(BAD);
                    }
                    d.compressed_block(data.get(at..at + size).ok_or(BAD)?)?;
                    at += size;
                }
                _ => return Err(BAD),
            }
            if last {
                break;
            }
        }
        if checksum {
            at += 4;
        }
        data = data.get(at..).ok_or(BAD)?;
    }
    Ok(d.out)
}
