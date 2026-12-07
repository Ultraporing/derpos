//! The fast inflate decoder, after libdeflate: the bit buffer is refilled with one 8-byte load, the lookup tables
//! give kind, length, extra bits and base of a symbol at once (`table.rs`), literals come two per refill, and
//! matches are copied in words into the slack of the output buffer (`output.rs`). The loop runs while at least
//! 8 input bytes and room for the longest match remain; the last few symbols of the input go through the careful
//! step by step decoder. Every length, distance and code is checked as in `reference.rs`.

use super::table::{self, DistanceTable, Kind, LiteralTable, MetaTable, Table};
use super::{Bits, TRUNCATED};
use crate::crypto::Result;
use crate::crypto::output::{Output, copy_back};
use alloc::vec::Vec;

/// What one step of the decoder may write past `pos`: a match of 258 bytes and the 16 bytes a word copy overshoots.
const SLACK: usize = 288;

/// Decodes the next symbol; the entry has the code length, the kind and the value.
fn decode<const N: usize>(table: &Table<N>, bits: &mut Bits) -> Result<u32> {
    if bits.count < 15 {
        bits.refill();
    }
    let mut entry = table.fast[bits.buffer as usize & Table::<N>::MASK];
    if entry == 0 {
        entry = table.long_code(bits.buffer).ok_or("invalid Huffman code")?;
    }
    bits.consume(table::code_bits(entry))?;
    Ok(entry)
}

fn fixed_codes(literals: &mut LiteralTable, distances: &mut DistanceTable) -> Result<()> {
    let mut lengths = [8u8; 288];
    lengths[144..256].fill(9);
    lengths[256..280].fill(7);
    literals.build(&lengths, false, Kind::Literals)?;
    // 30 and 31 take part in the code but are rejected when decoded.
    distances.build(&[5; 32], false, Kind::Distances)
}

/// Reads the code descriptions at the start of a dynamic block.
fn dynamic_codes(bits: &mut Bits, literals: &mut LiteralTable, distances: &mut DistanceTable) -> Result<()> {
    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
    let literal_count = bits.take(5)? as usize + 257;
    let distance_count = bits.take(5)? as usize + 1;
    let meta_count = bits.take(4)? as usize + 4;
    if literal_count > 286 || distance_count > 30 {
        return Err("too many Huffman symbols");
    }
    let mut meta = [0u8; 19];
    for &i in &ORDER[..meta_count] {
        meta[i] = bits.take(3)? as u8;
    }
    let mut meta_table = MetaTable::EMPTY;
    meta_table.build(&meta, false, Kind::Plain)?;
    let total = literal_count + distance_count;
    let mut lengths = [0u8; 286 + 30];
    let mut n = 0;
    while n < total {
        let symbol = table::value(decode(&meta_table, bits)?);
        let (value, repeat) = match symbol {
            0..=15 => (symbol as u8, 1),
            16 if n > 0 => (lengths[n - 1], 3 + bits.take(2)?),
            17 => (0, 3 + bits.take(3)?),
            18 => (0, 11 + bits.take(7)?),
            _ => return Err("bad code length repeat"),
        };
        let end = n + repeat as usize;
        if end > total {
            return Err("bad code length repeat");
        }
        lengths[n..end].fill(value);
        n = end;
    }
    if lengths[256] == 0 {
        return Err("no end-of-block code");
    }
    literals.build(&lengths[..literal_count], true, Kind::Literals)?;
    distances.build(&lengths[literal_count..total], true, Kind::Distances)
}

/// The fast loop. Returns true at the end of the block. It stops when fewer than 8 input bytes or less than
/// `SLACK` bytes of output room remain. `o.pos` may be past the limit afterwards; the caller checks.
fn fast_loop(
    bits: &mut Bits,
    literals: &LiteralTable,
    distances: &DistanceTable,
    o: &mut Output,
    start: usize,
) -> Result<bool> {
    let data = bits.data;
    let (mut ip, mut buffer, mut count) = (bits.next, bits.buffer, bits.count);
    if count > 63 {
        // A full buffer: give the last byte back, the refill below needs a shift of less than 64.
        (ip, count) = (ip - 1, count - 8);
        buffer &= (1 << count) - 1;
    }
    let mut op = o.pos;
    let out = &mut o.buf[..];
    let mut end = false;
    while op + SLACK <= out.len() {
        // Refill with whole bytes, as many as fit: the bits above `count` are the next stream bits, so loading
        // them again later changes nothing.
        let Some(word) = data.get(ip..).and_then(|d| d.first_chunk::<8>()) else { break };
        buffer |= u64::from_le_bytes(*word) << count;
        ip += ((63 - count) >> 3) as usize;
        count |= 56;
        let mut e = literals.fast[buffer as usize & LiteralTable::MASK];
        if e & table::LITERAL != 0 {
            buffer >>= table::code_bits(e);
            count -= table::code_bits(e);
            out[op] = table::value(e) as u8;
            op += 1;
            e = literals.fast[buffer as usize & LiteralTable::MASK];
            if e & table::LITERAL != 0 {
                buffer >>= table::code_bits(e);
                count -= table::code_bits(e);
                out[op] = table::value(e) as u8;
                op += 1;
            }
            continue;
        }
        if e == 0 {
            e = literals.long_code(buffer).ok_or("invalid Huffman code")?;
            if e & table::LITERAL != 0 {
                buffer >>= table::code_bits(e);
                count -= table::code_bits(e);
                out[op] = table::value(e) as u8;
                op += 1;
                continue;
            }
        }
        buffer >>= table::code_bits(e);
        count -= table::code_bits(e);
        if e & table::LENGTH != 0 {
            let extra = table::extra_bits(e);
            let length = table::value(e) + (buffer & ((1 << extra) - 1)) as usize;
            buffer >>= extra;
            count -= extra;
            let mut d = distances.fast[buffer as usize & DistanceTable::MASK];
            if d == 0 {
                d = distances.long_code(buffer).ok_or("invalid Huffman code")?;
            }
            buffer >>= table::code_bits(d);
            count -= table::code_bits(d);
            if d & table::LENGTH == 0 {
                return Err("bad distance symbol");
            }
            let extra = table::extra_bits(d);
            let distance = table::value(d) + (buffer & ((1 << extra) - 1)) as usize;
            buffer >>= extra;
            count -= extra;
            if distance > op - start {
                return Err("distance before start of output");
            }
            copy_back(out, op, distance, length);
            op += length;
        } else if e & table::END != 0 {
            end = true;
            break;
        } else {
            return Err("bad length symbol");
        }
    }
    // Hand the bits back the way `Bits` keeps them: nothing above `count`.
    (bits.next, bits.buffer, bits.count) = (ip, buffer & ((1 << count) - 1), count);
    o.pos = op;
    Ok(end)
}

/// One symbol with all the checks, for the end of the input. The caller made room for `SLACK` bytes.
fn slow_symbol(
    bits: &mut Bits,
    literals: &LiteralTable,
    distances: &DistanceTable,
    o: &mut Output,
    start: usize,
) -> Result<bool> {
    let e = decode(literals, bits)?;
    if e & table::LITERAL != 0 {
        if o.pos >= o.max() {
            return Err("output too large");
        }
        o.buf[o.pos] = table::value(e) as u8;
        o.pos += 1;
    } else if e & table::END != 0 {
        return Ok(true);
    } else if e & table::LENGTH == 0 {
        return Err("bad length symbol");
    } else {
        let length = table::value(e) + bits.take(table::extra_bits(e))? as usize;
        let d = decode(distances, bits)?;
        if d & table::LENGTH == 0 {
            return Err("bad distance symbol");
        }
        let distance = table::value(d) + bits.take(table::extra_bits(d))? as usize;
        if distance > o.pos - start {
            return Err("distance before start of output");
        }
        if length > o.max().saturating_sub(o.pos) {
            return Err("output too large");
        }
        copy_back(&mut o.buf, o.pos, distance, length);
        o.pos += length;
    }
    Ok(false)
}

fn compressed_block(
    bits: &mut Bits,
    literals: &LiteralTable,
    distances: &DistanceTable,
    o: &mut Output,
    start: usize,
) -> Result<()> {
    loop {
        o.ensure(SLACK)?;
        let end = fast_loop(bits, literals, distances, o, start)?;
        if o.pos > o.max() {
            return Err("output too large");
        }
        if end {
            return Ok(());
        }
        // It stopped for lack of output room (it has been made now) or of input.
        if bits.data.len() - bits.next < 8 {
            o.ensure(SLACK)?;
            if slow_symbol(bits, literals, distances, o, start)? {
                return Ok(());
            }
        }
    }
}

fn blocks(data: &[u8], o: &mut Output, start: usize) -> Result<usize> {
    let mut bits = Bits { data, next: 0, buffer: 0, count: 0 };
    let (mut literals, mut distances) = (LiteralTable::EMPTY, DistanceTable::EMPTY);
    loop {
        let last = bits.take(1)? == 1;
        match bits.take(2)? {
            0 => {
                let at = bits.align();
                let header = data.get(at..).and_then(|d| d.first_chunk::<4>()).ok_or(TRUNCATED)?;
                let length = u16::from_le_bytes([header[0], header[1]]);
                if length != !u16::from_le_bytes([header[2], header[3]]) {
                    return Err("bad stored block length");
                }
                let end = at + 4 + length as usize;
                let stored = data.get(at + 4..end).ok_or(TRUNCATED)?;
                if stored.len() > o.max().saturating_sub(o.pos) {
                    return Err("output too large");
                }
                o.ensure(stored.len())?;
                o.buf[o.pos..o.pos + stored.len()].copy_from_slice(stored);
                o.pos += stored.len();
                bits.next = end;
            }
            kind @ (1 | 2) => {
                if kind == 1 {
                    fixed_codes(&mut literals, &mut distances)?;
                } else {
                    dynamic_codes(&mut bits, &mut literals, &mut distances)?;
                }
                compressed_block(&mut bits, &literals, &distances, o, start)?;
            }
            _ => return Err("bad block type"),
        }
        if last {
            return Ok(bits.align());
        }
    }
}

/// Appends one DEFLATE stream to `out`, which may not grow beyond `max` bytes.
/// Returns the number of input bytes the stream occupied.
pub fn inflate_into(data: &[u8], out: &mut Vec<u8>, max: usize) -> Result<usize> {
    let start = out.len();
    let mut o = Output::new(core::mem::take(out), max, SLACK, data.len().saturating_mul(5));
    let result = blocks(data, &mut o, start);
    *out = o.finish();
    result
}
