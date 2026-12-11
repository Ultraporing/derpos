//! The sector ciphers of BitLocker. `offset` is the byte offset of the sector in the volume; it is the tweak or IV:
//! - AES-XTS (Windows 10 and later): tweak = offset / sector size (cryptsetup's `iv_large_sectors` for 4 KiB).
//! - AES-CBC (Windows 8): IV = AES(key, offset as 16 bytes little endian) ("eboiv" in dm-crypt).
//! - AES-CBC with the Elephant diffuser (Windows Vista and 7): before CBC the sector is XORed with a sector key
//!   (AES with the second key over the offset, and the offset with byte 15 = 0x80) and mixed by the diffusers A and
//!   B (Niels Ferguson, "AES-CBC + Elephant diffuser", 2006; same order and rotations as Linux dm-crypt).

use super::keys::Key;
use super::meta::Method;
use crate::crypto::aes::{Aes, BLOCK};
use crate::crypto::xts::Xts;
use alloc::vec::Vec;

pub enum Cipher {
    Xts(Xts),
    Cbc(Aes),
    Elephant { cbc: Aes, sector: Aes },
}

impl Cipher {
    pub fn new(method: Method, key: &Key) -> Option<Cipher> {
        let k = &key.0;
        Some(match method {
            Method::Xts128 | Method::Xts256 => Cipher::Xts(Xts::new(k)?),
            Method::Cbc128 | Method::Cbc256 => Cipher::Cbc(Aes::new(k)?),
            Method::Elephant128 | Method::Elephant256 => {
                let (cbc, sector) = k.split_at(k.len() / 2);
                Cipher::Elephant { cbc: Aes::new(cbc)?, sector: Aes::new(sector)? }
            }
        })
    }

    /// Decrypts the sectors of `size` bytes in `data`, the first at byte `offset`.
    pub fn decrypt(&self, offset: u64, size: usize, data: &mut [u8]) {
        for (n, s) in data.chunks_exact_mut(size).enumerate() {
            let at = offset + (n * size) as u64;
            match self {
                Cipher::Xts(xts) => {
                    xts.decrypt(u128::from(at / size as u64), s);
                }
                Cipher::Cbc(aes) => cbc_decrypt(aes, at, s),
                Cipher::Elephant { cbc, sector } => {
                    cbc_decrypt(cbc, at, s);
                    diffuse(sector, at, s, false);
                }
            }
        }
    }

    pub fn encrypt(&self, offset: u64, size: usize, data: &mut [u8]) {
        for (n, s) in data.chunks_exact_mut(size).enumerate() {
            let at = offset + (n * size) as u64;
            match self {
                Cipher::Xts(xts) => {
                    xts.encrypt(u128::from(at / size as u64), s);
                }
                Cipher::Cbc(aes) => cbc_encrypt(aes, at, s),
                Cipher::Elephant { cbc, sector } => {
                    diffuse(sector, at, s, true);
                    cbc_encrypt(cbc, at, s);
                }
            }
        }
    }
}

/// The IV of a sector: its byte offset encrypted.
fn iv(aes: &Aes, offset: u64) -> [u8; BLOCK] {
    let mut block = [u128::from(offset).to_le_bytes()];
    aes.encrypt_blocks(&mut block);
    block[0]
}

/// All blocks decrypted at once (the instructions work best on many), then each XORed with the block before it.
fn cbc_decrypt(aes: &Aes, offset: u64, sector: &mut [u8]) {
    let cipher: Vec<u8> = sector.to_vec();
    let (blocks, _) = sector.as_chunks_mut::<BLOCK>();
    aes.decrypt_blocks(blocks);
    let first = iv(aes, offset);
    for (n, block) in blocks.iter_mut().enumerate() {
        let previous = if n == 0 { &first[..] } else { &cipher[(n - 1) * BLOCK..n * BLOCK] };
        block.iter_mut().zip(previous).for_each(|(b, p)| *b ^= p);
    }
}

/// One block after the other: each depends on the one before.
fn cbc_encrypt(aes: &Aes, offset: u64, sector: &mut [u8]) {
    let mut chain = iv(aes, offset);
    for block in sector.as_chunks_mut::<BLOCK>().0 {
        block.iter_mut().zip(&chain).for_each(|(b, c)| *b ^= c);
        aes.encrypt_blocks(core::slice::from_mut(block));
        chain = *block;
    }
}

const A_ROTATE: [u32; 4] = [9, 0, 13, 0];
const B_ROTATE: [u32; 4] = [0, 10, 0, 25];

/// The Elephant layer of one sector: on encryption XOR the sector key, then diffuser A, then B (each backwards);
/// on decryption B, then A (forwards), then the sector key.
fn diffuse(key: &Aes, offset: u64, sector: &mut [u8], encrypt: bool) {
    let mut e = [u128::from(offset).to_le_bytes(); 2];
    e[1][15] = 0x80;
    key.encrypt_blocks(&mut e);
    let sector_key = e.as_flattened();
    let mut words: Vec<u32> = sector.chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
    let n = words.len();
    let d = &mut words;
    let xor_key = |sector: &mut [u8]| {
        for chunk in sector.chunks_exact_mut(32) {
            chunk.iter_mut().zip(sector_key).for_each(|(b, k)| *b ^= k);
        }
    };
    if encrypt {
        xor_key(sector);
        for (w, b) in d.iter_mut().zip(sector.chunks_exact(4)) {
            *w = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        }
        for _ in 0..5 {
            for i in (0..n).rev() {
                let v = d[(i + n - 2) % n] ^ d[(i + n - 5) % n].rotate_left(A_ROTATE[i % 4]);
                d[i] = d[i].wrapping_sub(v);
            }
        }
        for _ in 0..3 {
            for i in (0..n).rev() {
                let v = d[(i + 2) % n] ^ d[(i + 5) % n].rotate_left(B_ROTATE[i % 4]);
                d[i] = d[i].wrapping_sub(v);
            }
        }
    } else {
        for _ in 0..3 {
            for i in 0..n {
                let v = d[(i + 2) % n] ^ d[(i + 5) % n].rotate_left(B_ROTATE[i % 4]);
                d[i] = d[i].wrapping_add(v);
            }
        }
        for _ in 0..5 {
            for i in 0..n {
                let v = d[(i + n - 2) % n] ^ d[(i + n - 5) % n].rotate_left(A_ROTATE[i % 4]);
                d[i] = d[i].wrapping_add(v);
            }
        }
    }
    for (b, w) in sector.chunks_exact_mut(4).zip(d.iter()) {
        b.copy_from_slice(&w.to_le_bytes());
    }
    if !encrypt {
        xor_key(sector);
    }
    e = [[0; BLOCK]; 2];
    core::hint::black_box(&e);
}

/// Every cipher there and back over two sizes, and the sectors differ from the plaintext and from each other.
pub fn selftest() -> bool {
    let key = Key((0..64).collect());
    [Method::Xts128, Method::Xts256, Method::Cbc128, Method::Cbc256, Method::Elephant128, Method::Elephant256]
        .iter()
        .all(|&method| {
            let length = match method {
                Method::Xts128 | Method::Cbc256 | Method::Elephant128 => 32,
                Method::Cbc128 => 16,
                _ => 64,
            };
            let Some(cipher) = Cipher::new(method, &Key(key.0[..length].to_vec())) else { return false };
            [512usize, 4096].iter().all(|&size| {
                let plain: Vec<u8> = (0..2 * size).map(|i| (i * 7 + 3) as u8).collect();
                let mut data = plain.clone();
                cipher.encrypt(8192, size, &mut data);
                let changed = data[..size] != plain[..size] && data[size..] != plain[size..];
                cipher.decrypt(8192, size, &mut data);
                changed && data == plain
            })
        })
}
