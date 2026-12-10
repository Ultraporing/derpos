//! Argon2d, Argon2i and Argon2id, version 0x13 (RFC 9106). The memory-hard password hash of LUKS2.
//!
//! The lanes are filled one after the other, slice by slice: within a slice no lane reads what another lane
//! writes in the same slice, so this gives the same result as running them in parallel. The caller bounds the
//! memory (it comes from a foreign disk); here it is only checked that the sizes do not overflow and that the
//! allocation succeeds. The memory is zeroed when the hash is done, also when it fails.
//! Known answers: RFC 9106 section 5 (checked in `selftest`).

use super::blake2b::{Blake2b, long_hash};
use alloc::vec::Vec;

const WORDS: usize = 128; // a block is 1 KiB
const SLICES: u32 = 4;
const VERSION: u32 = 0x13;

type Block = [u64; WORDS];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    D = 0,
    I = 1,
    Id = 2,
}

#[derive(Clone, Copy)]
pub struct Params {
    pub kind: Kind,
    /// passes over the memory
    pub time: u32,
    /// KiB
    pub memory: u32,
    pub lanes: u32,
}

impl Params {
    /// The blocks (KiB) really used: a multiple of 4 per lane.
    pub fn blocks(&self) -> u64 {
        let per = 4 * u64::from(self.lanes.max(1));
        u64::from(self.memory) / per * per
    }
}

/// Blocks that are zeroed when dropped.
struct Memory(Vec<Block>);

impl Drop for Memory {
    fn drop(&mut self) {
        for b in self.0.iter_mut() {
            b.fill(0);
        }
        core::hint::black_box(&self.0);
    }
}

#[inline(always)]
fn blamka(x: u64, y: u64) -> u64 {
    x.wrapping_add(y).wrapping_add(2u64.wrapping_mul(u64::from(x as u32)).wrapping_mul(u64::from(y as u32)))
}

#[inline(always)]
fn gb(v: &mut Block, a: usize, b: usize, c: usize, d: usize) {
    v[a] = blamka(v[a], v[b]);
    v[d] = (v[d] ^ v[a]).rotate_right(32);
    v[c] = blamka(v[c], v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(24);
    v[a] = blamka(v[a], v[b]);
    v[d] = (v[d] ^ v[a]).rotate_right(16);
    v[c] = blamka(v[c], v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(63);
}

/// The permutation P on the 16 words at these positions of the block.
#[inline(always)]
fn permute(r: &mut Block, at: [usize; 16]) {
    let mut v = [0u64; WORDS];
    for (i, &p) in at.iter().enumerate() {
        v[i] = r[p];
    }
    gb(&mut v, 0, 4, 8, 12);
    gb(&mut v, 1, 5, 9, 13);
    gb(&mut v, 2, 6, 10, 14);
    gb(&mut v, 3, 7, 11, 15);
    gb(&mut v, 0, 5, 10, 15);
    gb(&mut v, 1, 6, 11, 12);
    gb(&mut v, 2, 7, 8, 13);
    gb(&mut v, 3, 4, 9, 14);
    for (i, &p) in at.iter().enumerate() {
        r[p] = v[i];
    }
}

/// The compression function G: `out` = G(x, y), or `out` ^= G(x, y) when `xor`.
fn compress(x: &Block, y: &Block, out: &mut Block, xor: bool) {
    let mut r = [0u64; WORDS];
    for i in 0..WORDS {
        r[i] = x[i] ^ y[i];
    }
    let mut q = r;
    for row in 0..8 {
        permute(&mut q, core::array::from_fn(|i| 16 * row + i));
    }
    for column in 0..8 {
        permute(&mut q, core::array::from_fn(|i| 2 * column + (i / 2) * 16 + i % 2));
    }
    for i in 0..WORDS {
        let z = q[i] ^ r[i];
        out[i] = if xor { out[i] ^ z } else { z };
    }
}

fn to_bytes(b: &Block) -> [u8; 1024] {
    let mut out = [0u8; 1024];
    for (bytes, w) in out.as_chunks_mut::<8>().0.iter_mut().zip(b) {
        *bytes = w.to_le_bytes();
    }
    out
}

fn from_bytes(bytes: &[u8; 1024]) -> Block {
    let mut b = [0u64; WORDS];
    for (w, bytes) in b.iter_mut().zip(bytes.as_chunks::<8>().0) {
        *w = u64::from_le_bytes(*bytes);
    }
    b
}

fn h0(p: &Params, out_len: usize, password: &[u8], salt: &[u8], secret: &[u8], ad: &[u8]) -> [u8; 72] {
    let mut h = Blake2b::new(64);
    for n in [p.lanes, out_len as u32, p.memory, p.time, VERSION, p.kind as u32] {
        h.update(&n.to_le_bytes());
    }
    for part in [password, salt, secret, ad] {
        h.update(&(part.len() as u32).to_le_bytes());
        h.update(part);
    }
    let mut out = [0u8; 72];
    h.finish_into(&mut out[..64]);
    out
}

struct Shape {
    lanes: usize,
    lane_length: usize,
    segment: usize,
}

/// Where block `index` of this segment takes its reference from (RFC 9106 section 3.4.1.2).
fn reference(s: &Shape, pass: u32, slice: usize, index: usize, j1: u64, same_lane: bool) -> usize {
    let area = if pass == 0 {
        if slice == 0 || same_lane {
            slice * s.segment + index - 1
        } else {
            slice * s.segment - usize::from(index == 0)
        }
    } else if same_lane {
        s.lane_length - s.segment + index - 1
    } else {
        s.lane_length - s.segment - usize::from(index == 0)
    };
    let x = (j1 * j1) >> 32;
    let y = (area as u64 * x) >> 32;
    let relative = area - 1 - y as usize;
    let start = if pass == 0 || slice == SLICES as usize - 1 { 0 } else { (slice + 1) * s.segment };
    (start + relative) % s.lane_length
}

fn fill_segment(m: &mut [Block], s: &Shape, p: &Params, pass: u32, slice: usize, lane: usize) {
    let independent = p.kind == Kind::I || (p.kind == Kind::Id && pass == 0 && slice < 2);
    let zero = [0u64; WORDS];
    let mut input = [0u64; WORDS];
    let mut addresses = [0u64; WORDS];
    input[..6].copy_from_slice(&[
        u64::from(pass),
        lane as u64,
        slice as u64,
        (s.lanes * s.lane_length) as u64,
        u64::from(p.time),
        p.kind as u64,
    ]);
    let next_addresses = |input: &mut Block, addresses: &mut Block| {
        input[6] += 1;
        let mut t = [0u64; WORDS];
        compress(&zero, input, &mut t, false);
        compress(&zero, &t, addresses, false);
    };
    let first = if pass == 0 && slice == 0 { 2 } else { 0 };
    if independent && first == 2 {
        next_addresses(&mut input, &mut addresses);
    }
    for index in first..s.segment {
        let current = lane * s.lane_length + slice * s.segment + index;
        let previous = if current % s.lane_length == 0 { current + s.lane_length - 1 } else { current - 1 };
        let random = if independent {
            if index % WORDS == 0 {
                next_addresses(&mut input, &mut addresses);
            }
            addresses[index % WORDS]
        } else {
            m[previous][0]
        };
        let ref_lane = if pass == 0 && slice == 0 { lane } else { ((random >> 32) % s.lanes as u64) as usize };
        let column = reference(s, pass, slice, index, random & 0xFFFF_FFFF, ref_lane == lane);
        let (x, y) = (m[previous], m[ref_lane * s.lane_length + column]);
        compress(&x, &y, &mut m[current], pass != 0);
    }
}

/// Fills `out` (4 bytes or more) with the hash. Errors: bad parameters or not enough memory.
pub fn hash(p: &Params, password: &[u8], salt: &[u8], secret: &[u8], ad: &[u8], out: &mut [u8]) -> super::Result<()> {
    if out.len() < 4 || u32::try_from(out.len()).is_err() || p.time == 0 || !(1..1 << 24).contains(&p.lanes) {
        return Err("argon2: bad parameters");
    }
    if u64::from(p.memory) < 8 * u64::from(p.lanes) || salt.len() < 8 {
        return Err("argon2: bad parameters");
    }
    let blocks = usize::try_from(p.blocks()).map_err(|_| "argon2: too much memory")?;
    blocks.checked_mul(1024).ok_or("argon2: too much memory")?;
    let lanes = p.lanes as usize;
    let s = Shape { lanes, lane_length: blocks / lanes, segment: blocks / lanes / SLICES as usize };
    let mut memory = Memory(Vec::new());
    memory.0.try_reserve_exact(blocks).map_err(|_| "argon2: not enough memory")?;
    memory.0.resize(blocks, [0; WORDS]);
    let m = &mut memory.0;
    let mut seed = h0(p, out.len(), password, salt, secret, ad);
    let mut bytes = [0u8; 1024];
    for lane in 0..lanes {
        for column in 0..2u32 {
            seed[64..68].copy_from_slice(&column.to_le_bytes());
            seed[68..72].copy_from_slice(&(lane as u32).to_le_bytes());
            long_hash(&[&seed], &mut bytes);
            m[lane * s.lane_length + column as usize] = from_bytes(&bytes);
        }
    }
    seed.fill(0);
    for pass in 0..p.time {
        for slice in 0..SLICES as usize {
            for lane in 0..lanes {
                fill_segment(m, &s, p, pass, slice, lane);
            }
        }
    }
    let mut last = m[s.lane_length - 1];
    for lane in 1..lanes {
        let b = &m[lane * s.lane_length + s.lane_length - 1];
        last.iter_mut().zip(b).for_each(|(a, b)| *a ^= b);
    }
    bytes = to_bytes(&last);
    long_hash(&[&bytes], out);
    bytes.fill(0);
    last.fill(0);
    core::hint::black_box((&bytes, &last, &seed));
    Ok(())
}

/// RFC 9106 section 5: the three kinds with 32 KiB, 3 passes, 4 lanes, secret and associated data.
pub fn selftest() -> bool {
    let expected: [(Kind, [u8; 32]); 3] = [
        (Kind::D, *b"\x51\x2b\x39\x1b\x6f\x11\x62\x97\x53\x71\xd3\x09\x19\x73\x42\x94\xf8\x68\xe3\xbe\x39\x84\xf3\xc1\xa1\x3a\x4d\xb9\xfa\xbe\x4a\xcb"),
        (Kind::I, *b"\xc8\x14\xd9\xd1\xdc\x7f\x37\xaa\x13\xf0\xd7\x7f\x24\x94\xbd\xa1\xc8\xde\x6b\x01\x6d\xd3\x88\xd2\x99\x52\xa4\xc4\x67\x2b\x6c\xe8"),
        (Kind::Id, *b"\x0d\x64\x0d\xf5\x8d\x78\x76\x6c\x08\xc0\x37\xa3\x4a\x8b\x53\xc9\xd0\x1e\xf0\x45\x2d\x75\xb6\x5e\xb5\x25\x20\xe9\x6b\x01\xe6\x59"),
    ];
    let known = expected.iter().all(|(kind, tag)| {
        let p = Params { kind: *kind, time: 3, memory: 32, lanes: 4 };
        let mut out = [0u8; 32];
        hash(&p, &[1; 32], &[2; 16], &[3; 8], &[4; 12], &mut out).is_ok() && out == *tag
    });
    let bad = Params { kind: Kind::Id, time: 1, memory: 7, lanes: 1 };
    known && hash(&bad, b"x", &[0; 16], &[], &[], &mut [0; 32]).is_err()
}
