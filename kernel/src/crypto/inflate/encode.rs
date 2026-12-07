//! A small DEFLATE encoder (greedy matches, Huffman codes from the block's own statistics) for the self test and the
//! benchmark: there are no compressed fixtures for inflate beyond a few tiny ones, and the decoders need streams
//! with all block types, long codes, all lengths and distances, and matches that overlap themselves.

use super::{DISTANCE_BASE, DISTANCE_EXTRA, LENGTH_BASE, LENGTH_EXTRA};
use crate::crypto::sample::Rng;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq)]
enum Block {
    Stored,
    Fixed,
    Dynamic,
}

/// Writes bits, least significant first.
struct BitWriter {
    out: Vec<u8>,
    acc: u64,
    count: u32,
}

impl BitWriter {
    fn put(&mut self, value: u32, bits: u32) {
        self.acc |= (value as u64) << self.count;
        self.count += bits;
        while self.count >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.count -= 8;
        }
    }

    /// A Huffman code goes out most significant bit first.
    fn code(&mut self, code: u16, length: u8) {
        self.put((code.reverse_bits() >> (16 - length)) as u32, length as u32);
    }

    fn align(&mut self) {
        if self.count > 0 {
            self.put(0, 8 - self.count);
        }
    }
}

/// A literal (`length` is 0 and `value` the byte) or a match.
#[derive(Clone, Copy)]
struct Token {
    length: u16,
    value: u16,
}

/// Greedy matching with one probe of a hash table of 3-byte sequences.
fn tokens(data: &[u8]) -> Vec<Token> {
    let mut table = alloc::vec![0usize; 1 << 15]; // position + 1 of the last occurrence
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let mut length = 0;
        let mut distance = 0;
        if let Some(&[a, b, c]) = data[i..].first_chunk::<3>() {
            let hash = ((a as usize) << 10 ^ (b as usize) << 5 ^ c as usize) & 0x7FFF;
            let previous = core::mem::replace(&mut table[hash], i + 1);
            if previous > 0 && i - (previous - 1) <= 32768 {
                let from = previous - 1;
                length = data[i..].iter().zip(&data[from..]).take(258).take_while(|(x, y)| x == y).count();
                distance = i - from;
            }
        }
        if length >= 3 {
            out.push(Token { length: length as u16, value: distance as u16 });
            i += length;
        } else {
            out.push(Token { length: 0, value: data[i] as u16 });
            i += 1;
        }
    }
    out
}

/// Code lengths of at most `limit` bits for the symbol frequencies: a Huffman code, with the frequencies
/// flattened until it is short enough. At least two symbols get a code if `two` is set.
fn lengths(freq: &[u32], limit: u8, two: bool) -> Vec<u8> {
    let mut freq: Vec<u64> = freq.iter().map(|&f| f as u64).collect();
    if two {
        for i in 0..2 {
            if freq.iter().filter(|&&f| f > 0).count() < 2 && freq[i] == 0 {
                freq[i] = 1;
            }
        }
    }
    loop {
        let mut result = alloc::vec![0u8; freq.len()];
        // nodes: (weight, parent); the leaves come first, in symbol order of the used ones
        let used: Vec<usize> = (0..freq.len()).filter(|&s| freq[s] > 0).collect();
        match used.len() {
            0 => return result,
            1 => {
                result[used[0]] = 1;
                return result;
            }
            _ => {}
        }
        let mut nodes: Vec<(u64, usize)> = used.iter().map(|&s| (freq[s], usize::MAX)).collect();
        let mut live: Vec<usize> = (0..nodes.len()).collect();
        while live.len() > 1 {
            live.sort_by_key(|&n| core::cmp::Reverse(nodes[n].0));
            let (a, b) = (live.pop().unwrap_or(0), live.pop().unwrap_or(0));
            nodes.push((nodes[a].0 + nodes[b].0, usize::MAX));
            let parent = nodes.len() - 1;
            nodes[a].1 = parent;
            nodes[b].1 = parent;
            live.push(parent);
        }
        let mut too_long = false;
        for (leaf, &symbol) in used.iter().enumerate() {
            let (mut depth, mut node) = (0u8, leaf);
            while nodes[node].1 != usize::MAX {
                node = nodes[node].1;
                depth += 1;
            }
            too_long |= depth > limit;
            result[symbol] = depth;
        }
        if !too_long {
            return result;
        }
        for f in freq.iter_mut().filter(|f| **f > 0) {
            *f = (*f + 1) / 2;
        }
    }
}

/// The canonical code of every symbol (most significant bit first).
fn codes(lengths: &[u8]) -> Vec<u16> {
    let mut count = [0u16; 16];
    for &l in lengths {
        count[l as usize] += 1;
    }
    count[0] = 0;
    let mut next = [0u16; 16];
    for l in 1..16 {
        next[l] = (next[l - 1] + count[l - 1]) << 1;
    }
    lengths
        .iter()
        .map(|&l| {
            let code = next[l as usize];
            next[l as usize] += 1;
            code
        })
        .collect()
}

fn length_symbol(length: u16) -> usize {
    (0..LENGTH_BASE.len()).rev().find(|&i| LENGTH_BASE[i] <= length).unwrap_or(0)
}

fn distance_symbol(distance: u16) -> usize {
    (0..DISTANCE_BASE.len()).rev().find(|&i| DISTANCE_BASE[i] <= distance).unwrap_or(0)
}

/// Writes the tokens with the given codes, then the end of block.
fn write_tokens(w: &mut BitWriter, tokens: &[Token], lit: (&[u16], &[u8]), dist: (&[u16], &[u8])) {
    for t in tokens {
        if t.length == 0 {
            w.code(lit.0[t.value as usize], lit.1[t.value as usize]);
            continue;
        }
        let i = length_symbol(t.length);
        w.code(lit.0[257 + i], lit.1[257 + i]);
        w.put((t.length - LENGTH_BASE[i]) as u32, LENGTH_EXTRA[i] as u32);
        let d = distance_symbol(t.value);
        w.code(dist.0[d], dist.1[d]);
        w.put((t.value - DISTANCE_BASE[d]) as u32, DISTANCE_EXTRA[d] as u32);
    }
    w.code(lit.0[256], lit.1[256]);
}

/// The code lengths as run-length coded symbols: (symbol, extra bits value, number of extra bits).
fn run_lengths(all: &[u8]) -> Vec<(usize, u32, u32)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < all.len() {
        let value = all[i];
        let run = all[i..].iter().take_while(|&&l| l == value).count();
        if value == 0 && run >= 3 {
            let n = run.min(138);
            out.push(if n >= 11 { (18, n as u32 - 11, 7) } else { (17, n as u32 - 3, 3) });
            i += n;
        } else if value != 0 && run >= 4 {
            out.push((value as usize, 0, 0));
            let n = (run - 1).min(6);
            out.push((16, n as u32 - 3, 2));
            i += 1 + n;
        } else {
            out.push((value as usize, 0, 0));
            i += 1;
        }
    }
    out
}

fn dynamic_block(w: &mut BitWriter, tokens: &[Token], last: bool) {
    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
    let mut lit_freq = [0u32; 286];
    let mut dist_freq = [0u32; 30];
    lit_freq[256] = 1;
    for t in tokens {
        if t.length == 0 {
            lit_freq[t.value as usize] += 1;
        } else {
            lit_freq[257 + length_symbol(t.length)] += 1;
            dist_freq[distance_symbol(t.value)] += 1;
        }
    }
    let lit_lengths = lengths(&lit_freq, 15, false);
    let dist_lengths = lengths(&dist_freq, 15, false);
    let lit_count = (257..=286).rev().find(|&n| lit_lengths[n - 1] > 0).unwrap_or(257);
    let dist_count = (1..=30).rev().find(|&n| dist_lengths[n - 1] > 0).unwrap_or(1);
    let all: Vec<u8> = lit_lengths[..lit_count].iter().chain(&dist_lengths[..dist_count]).copied().collect();
    let runs = run_lengths(&all);
    let mut meta_freq = [0u32; 19];
    for &(symbol, ..) in &runs {
        meta_freq[symbol] += 1;
    }
    let meta_lengths = lengths(&meta_freq, 7, true);
    let meta_count = (4..=19).rev().find(|&n| meta_lengths[ORDER[n - 1]] > 0).unwrap_or(4);
    w.put(last as u32, 1);
    w.put(2, 2);
    w.put(lit_count as u32 - 257, 5);
    w.put(dist_count as u32 - 1, 5);
    w.put(meta_count as u32 - 4, 4);
    for &i in &ORDER[..meta_count] {
        w.put(meta_lengths[i] as u32, 3);
    }
    let meta_codes = codes(&meta_lengths);
    for (symbol, extra, bits) in runs {
        w.code(meta_codes[symbol], meta_lengths[symbol]);
        w.put(extra, bits);
    }
    write_tokens(w, tokens, (&codes(&lit_lengths), &lit_lengths), (&codes(&dist_lengths), &dist_lengths));
}

fn fixed_block(w: &mut BitWriter, tokens: &[Token], last: bool) {
    let mut lit_lengths = [8u8; 288];
    lit_lengths[144..256].fill(9);
    lit_lengths[256..280].fill(7);
    w.put(last as u32, 1);
    w.put(1, 2);
    write_tokens(w, tokens, (&codes(&lit_lengths), &lit_lengths), (&codes(&[5; 32]), &[5; 32]));
}

fn stored_blocks(w: &mut BitWriter, bytes: &[u8], last: bool) {
    let count = bytes.len().div_ceil(65535).max(1);
    for i in 0..count {
        let piece = &bytes[(i * 65535).min(bytes.len())..((i + 1) * 65535).min(bytes.len())];
        w.put((last && i + 1 == count) as u32, 1);
        w.put(0, 2);
        w.align();
        w.out.extend_from_slice(&(piece.len() as u16).to_le_bytes());
        w.out.extend_from_slice(&(!(piece.len() as u16)).to_le_bytes());
        w.out.extend_from_slice(piece);
    }
}

/// Compresses `data` into blocks; `choose` gives the type and the number of tokens of the next block.
fn compress(data: &[u8], mut choose: impl FnMut() -> (Block, usize)) -> Vec<u8> {
    let tokens = tokens(data);
    let mut w = BitWriter { out: Vec::new(), acc: 0, count: 0 };
    let (mut at, mut byte) = (0, 0);
    loop {
        let (kind, n) = choose();
        let block = &tokens[at..(at + n.max(1)).min(tokens.len())];
        at += block.len();
        let size: usize = block.iter().map(|t| if t.length == 0 { 1 } else { t.length as usize }).sum();
        let last = at == tokens.len();
        match kind {
            Block::Stored => stored_blocks(&mut w, &data[byte..byte + size], last),
            Block::Fixed => fixed_block(&mut w, block, last),
            Block::Dynamic => dynamic_block(&mut w, block, last),
        }
        byte += size;
        if last {
            w.align();
            return w.out;
        }
    }
}

/// A stream of blocks of random kinds and sizes (stored, fixed and dynamic).
pub fn mixed(data: &[u8], rng: &mut Rng) -> Vec<u8> {
    compress(data, || {
        let kind = match rng.below(10) {
            0 => Block::Stored,
            1 | 2 => Block::Fixed,
            _ => Block::Dynamic,
        };
        let size = if rng.below(4) == 0 { 40 } else { 5000 };
        (kind, 1 + rng.below(size))
    })
}

/// Dynamic blocks of 16384 tokens, like a real compressor.
pub fn dynamic(data: &[u8]) -> Vec<u8> {
    compress(data, || (Block::Dynamic, 16384))
}
