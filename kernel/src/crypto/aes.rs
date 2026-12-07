//! AES-128 and AES-256 (FIPS 197). The AES instructions do the work when the CPU has them (`crate::hw::aes`); the
//! software here is the fallback and the reference. It uses no tables indexed by secret bytes: the S-box is computed,
//! which is slow but does not leak the key through the cache.

pub const BLOCK: usize = 16;
const MAX_KEYS: usize = 15;

/// The round keys for both directions (decryption in the "equivalent inverse cipher" order the instructions use).
pub struct Aes {
    encrypt: [[u8; BLOCK]; MAX_KEYS],
    decrypt: [[u8; BLOCK]; MAX_KEYS],
    rounds: usize,
}

fn double(a: u8) -> u8 {
    a << 1 ^ (0x1B & 0u8.wrapping_sub(a >> 7))
}

fn multiply(a: u8, b: u8) -> u8 {
    let (mut a, mut product) = (a, 0);
    for bit in 0..8 {
        product ^= a & 0u8.wrapping_sub(b >> bit & 1);
        a = double(a);
    }
    product
}

/// x^254, the inverse in GF(2^8) (0 stays 0).
fn inverse(x: u8) -> u8 {
    let (mut result, mut power) = (1, x);
    for bit in 0..8 {
        if 254 >> bit & 1 != 0 {
            result = multiply(result, power);
        }
        power = multiply(power, power);
    }
    result
}

fn sbox(x: u8) -> u8 {
    let b = inverse(x);
    b ^ b.rotate_left(1) ^ b.rotate_left(2) ^ b.rotate_left(3) ^ b.rotate_left(4) ^ 0x63
}

fn unsbox(x: u8) -> u8 {
    inverse(x.rotate_left(1) ^ x.rotate_left(3) ^ x.rotate_left(6) ^ 0x05)
}

/// Multiplies each column by the matrix whose first row is `row` (rotated for the other rows).
fn mix(state: &mut [u8; BLOCK], row: [u8; 4]) {
    for column in state.chunks_exact_mut(4) {
        let old = [column[0], column[1], column[2], column[3]];
        for (r, out) in column.iter_mut().enumerate() {
            *out = (0..4).fold(0, |sum, c| sum ^ multiply(old[c], row[(c + 4 - r) % 4]));
        }
    }
}

const MIX: [u8; 4] = [2, 3, 1, 1];
const UNMIX: [u8; 4] = [14, 11, 13, 9];

/// Row `r` of the state moves `r` places to the left (`step` 1) or to the right (`step` 3).
fn shift(state: &mut [u8; BLOCK], step: usize) {
    let old = *state;
    for (i, out) in state.iter_mut().enumerate() {
        *out = old[(i + 4 * (step * (i % 4))) % BLOCK];
    }
}

fn add(state: &mut [u8; BLOCK], key: &[u8; BLOCK]) {
    state.iter_mut().zip(key).for_each(|(s, k)| *s ^= k);
}

/// The round keys are overwritten when the cipher is dropped.
impl Drop for Aes {
    fn drop(&mut self) {
        self.encrypt = [[0; BLOCK]; MAX_KEYS];
        self.decrypt = [[0; BLOCK]; MAX_KEYS];
        core::hint::black_box((&self.encrypt, &self.decrypt));
    }
}

impl Aes {
    /// The key is 16 or 32 bytes long; anything else is refused.
    pub fn new(key: &[u8]) -> Option<Aes> {
        let words = match key.len() {
            16 => 4,
            32 => 8,
            _ => return None,
        };
        let rounds = words + 6;
        let mut w = [[0u8; 4]; MAX_KEYS * 4];
        for (word, bytes) in w.iter_mut().zip(key.chunks_exact(4)) {
            word.copy_from_slice(bytes);
        }
        let mut round_constant = 1;
        for i in words..4 * (rounds + 1) {
            let mut t = w[i - 1];
            if i % words == 0 {
                t.rotate_left(1);
                t = t.map(sbox);
                t[0] ^= round_constant;
                round_constant = double(round_constant);
            } else if words == 8 && i % words == 4 {
                t = t.map(sbox);
            }
            w[i] = core::array::from_fn(|b| w[i - words][b] ^ t[b]);
        }
        let mut aes = Aes { encrypt: [[0; BLOCK]; MAX_KEYS], decrypt: [[0; BLOCK]; MAX_KEYS], rounds };
        for (n, key) in aes.encrypt.iter_mut().enumerate().take(rounds + 1) {
            *key = core::array::from_fn(|b| w[4 * n + b / 4][b % 4]);
        }
        for n in 0..=rounds {
            aes.decrypt[n] = aes.encrypt[rounds - n];
            if n != 0 && n != rounds {
                mix(&mut aes.decrypt[n], UNMIX);
            }
        }
        Some(aes)
    }

    fn encrypt_soft(&self, state: &mut [u8; BLOCK]) {
        add(state, &self.encrypt[0]);
        for round in 1..=self.rounds {
            *state = state.map(sbox);
            shift(state, 1);
            if round != self.rounds {
                mix(state, MIX);
            }
            add(state, &self.encrypt[round]);
        }
    }

    fn decrypt_soft(&self, state: &mut [u8; BLOCK]) {
        add(state, &self.decrypt[0]);
        for round in 1..=self.rounds {
            *state = state.map(unsbox);
            shift(state, 3);
            if round != self.rounds {
                mix(state, UNMIX);
            }
            add(state, &self.decrypt[round]);
        }
    }

    /// Encrypts whole blocks in place, each on its own.
    pub fn encrypt_blocks(&self, blocks: &mut [[u8; BLOCK]]) {
        if !crate::hw::aes::run(&self.encrypt[..=self.rounds], blocks, true) {
            blocks.iter_mut().for_each(|b| self.encrypt_soft(b));
        }
    }

    pub fn decrypt_blocks(&self, blocks: &mut [[u8; BLOCK]]) {
        if !crate::hw::aes::run(&self.decrypt[..=self.rounds], blocks, false) {
            blocks.iter_mut().for_each(|b| self.decrypt_soft(b));
        }
    }
}

/// FIPS 197 appendix C, through the instructions where there are some and through the software always.
pub fn selftest() -> bool {
    let key: [u8; 32] = core::array::from_fn(|i| i as u8);
    let plain: [u8; BLOCK] = core::array::from_fn(|i| (i * 0x11) as u8);
    let known: [(usize, u128); 2] =
        [(16, 0x69c4e0d86a7b0430d8cdb78070b4c55a), (32, 0x8ea2b7ca516745bfeafc49904b496089)];
    known.iter().all(|&(length, cipher)| {
        let Some(aes) = Aes::new(&key[..length]) else { return false };
        let mut soft = plain;
        aes.encrypt_soft(&mut soft);
        let mut back = soft;
        aes.decrypt_soft(&mut back);
        let mut fast = [plain; 3];
        aes.encrypt_blocks(&mut fast);
        let encrypted = fast == [soft; 3];
        aes.decrypt_blocks(&mut fast);
        soft == cipher.to_be_bytes() && back == plain && encrypted && fast == [plain; 3]
    }) && Aes::new(&key[..24]).is_none()
}
