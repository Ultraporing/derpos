//! Compares every fast decoder with its reference decoder on generated streams, and on damaged and truncated
//! copies of them (which must give errors, never panics, and the same answer from both).

use super::Result;
use super::sample::{Rng, corpus, damaged};
use alloc::vec::Vec;

type Decoder = fn(&[u8], usize) -> Result<Vec<u8>>;

const BIG: usize = 1 << 24;

/// Both decoders give the same output, or both fail, for the limit `max` and for half of it.
fn same(reference: Decoder, fast: Decoder, stream: &[u8], max: usize) -> bool {
    [max, max / 2].iter().all(|&m| reference(stream, m).ok() == fast(stream, m).ok())
}

/// `streams` must be valid: they decode, one byte less room is refused, and damaged copies give the same answer.
fn all_agree(reference: Decoder, fast: Decoder, streams: &[Vec<u8>]) -> bool {
    let mut rng = Rng(0x1234_5678_9ABC_DEF1);
    streams.iter().all(|stream| {
        let Ok(plain) = reference(stream, BIG) else { return false };
        let size = plain.len();
        let valid = fast(stream, BIG).ok().as_ref() == Some(&plain) && (size == 0 || fast(stream, size - 1).is_err());
        valid
            && same(reference, fast, stream, size + 64)
            && (0..12).all(|_| same(reference, fast, &damaged(&mut rng, stream), 3 * size + 64))
    })
}

/// Random bytes: most fail at once, but the first sequences are valid often enough to get somewhere.
fn noise_agrees(reference: Decoder, fast: Decoder) -> bool {
    let mut rng = Rng(0x0F0F_1234_5555_AAAA);
    (0..300).all(|_| {
        let len = 1 + rng.below(200);
        let bytes: Vec<u8> = (0..len).map(|_| (rng.next() >> 8) as u8).collect();
        same(reference, fast, &bytes, 4096)
    })
}

pub fn inflate() -> bool {
    let mut rng = Rng(0x1F1A_7E00);
    let inputs = corpus(0x1F1A_7E01, 60, 40_000);
    let streams: Vec<Vec<u8>> = inputs.iter().map(|data| super::inflate::encode::mixed(data, &mut rng)).collect();
    let (reference, fast): (Decoder, Decoder) = (super::inflate::reference::inflate, super::inflate::inflate);
    streams.iter().zip(&inputs).all(|(s, data)| fast(s, BIG).ok().as_ref() == Some(data))
        && all_agree(reference, fast, &streams)
        && noise_agrees(reference, fast)
}

pub fn lzo() -> bool {
    let mut rng = Rng(0x4C5A_4F00);
    let streams: Vec<Vec<u8>> = (0..60)
        .map(|_| {
            let size = rng.below(40_000);
            super::lzo::testgen::stream(&mut rng, size)
        })
        .collect();
    let (reference, fast): (Decoder, Decoder) = (super::lzo::reference::decompress, super::lzo::decompress);
    all_agree(reference, fast, &streams) && noise_agrees(reference, fast)
}

pub fn lz4() -> bool {
    let inputs = corpus(0x4C5A_3400, 60, 40_000);
    let streams: Vec<Vec<u8>> = inputs.iter().filter_map(|data| super::lz4::compress_block(data).ok()).collect();
    let (reference, fast): (Decoder, Decoder) = (super::lz4::reference::decompress_block, super::lz4::decompress_block);
    streams.len() == inputs.len()
        && streams.iter().zip(&inputs).all(|(s, data)| fast(s, BIG).ok().as_ref() == Some(data))
        && all_agree(reference, fast, &streams)
        && noise_agrees(reference, fast)
}
