//! ChaCha20-Poly1305 (RFC 8439), the AEAD cipher of TLS 1.3 used here.

use alloc::vec::Vec;

fn quarter(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

pub fn chacha_block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut state = [0u32; 16];
    state[..4].copy_from_slice(&[0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574]);
    for i in 0..8 {
        state[4 + i] = u32::from_le_bytes([key[4 * i], key[4 * i + 1], key[4 * i + 2], key[4 * i + 3]]);
    }
    state[12] = counter;
    for i in 0..3 {
        state[13 + i] = u32::from_le_bytes([nonce[4 * i], nonce[4 * i + 1], nonce[4 * i + 2], nonce[4 * i + 3]]);
    }
    let mut x = state;
    for _ in 0..10 {
        quarter(&mut x, 0, 4, 8, 12);
        quarter(&mut x, 1, 5, 9, 13);
        quarter(&mut x, 2, 6, 10, 14);
        quarter(&mut x, 3, 7, 11, 15);
        quarter(&mut x, 0, 5, 10, 15);
        quarter(&mut x, 1, 6, 11, 12);
        quarter(&mut x, 2, 7, 8, 13);
        quarter(&mut x, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        out[4 * i..4 * i + 4].copy_from_slice(&x[i].wrapping_add(state[i]).to_le_bytes());
    }
    out
}

fn chacha_xor(key: &[u8; 32], nonce: &[u8; 12], first_counter: u32, data: &mut [u8]) {
    for (n, chunk) in data.chunks_mut(64).enumerate() {
        let stream = chacha_block(key, first_counter + n as u32, nonce);
        for (byte, k) in chunk.iter_mut().zip(stream) {
            *byte ^= k;
        }
    }
}

// ------------------------------------------------------------ Poly1305

pub fn poly1305(key: &[u8; 32], message: &[u8]) -> [u8; 16] {
    const MASK: u64 = 0x3ff_ffff;
    let le = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as u64;
    let r = [
        le(key, 0) & 0x3ff_ffff,
        (le(key, 3) >> 2) & 0x3ff_ff03,
        (le(key, 6) >> 4) & 0x3ff_c0ff,
        (le(key, 9) >> 6) & 0x3f0_3fff,
        (le(key, 12) >> 8) & 0x00f_ffff,
    ];
    let s = [r[1] * 5, r[2] * 5, r[3] * 5, r[4] * 5];
    let mut h = [0u64; 5];
    for chunk in message.chunks(16) {
        let mut block = [0u8; 17];
        block[..chunk.len()].copy_from_slice(chunk);
        let hibit = if chunk.len() == 16 {
            1 << 24
        } else {
            block[chunk.len()] = 1;
            0
        };
        h[0] += le(&block, 0) & MASK;
        h[1] += (le(&block, 3) >> 2) & MASK;
        h[2] += (le(&block, 6) >> 4) & MASK;
        h[3] += (le(&block, 9) >> 6) & MASK;
        h[4] += (le(&block, 12) >> 8) | hibit;
        let d0 = h[0] * r[0] + h[1] * s[3] + h[2] * s[2] + h[3] * s[1] + h[4] * s[0];
        let mut d1 = h[0] * r[1] + h[1] * r[0] + h[2] * s[3] + h[3] * s[2] + h[4] * s[1];
        let mut d2 = h[0] * r[2] + h[1] * r[1] + h[2] * r[0] + h[3] * s[3] + h[4] * s[2];
        let mut d3 = h[0] * r[3] + h[1] * r[2] + h[2] * r[1] + h[3] * r[0] + h[4] * s[3];
        let mut d4 = h[0] * r[4] + h[1] * r[3] + h[2] * r[2] + h[3] * r[1] + h[4] * r[0];
        let mut c = d0 >> 26;
        h[0] = d0 & MASK;
        d1 += c;
        c = d1 >> 26;
        h[1] = d1 & MASK;
        d2 += c;
        c = d2 >> 26;
        h[2] = d2 & MASK;
        d3 += c;
        c = d3 >> 26;
        h[3] = d3 & MASK;
        d4 += c;
        c = d4 >> 26;
        h[4] = d4 & MASK;
        h[0] += c * 5;
        c = h[0] >> 26;
        h[0] &= MASK;
        h[1] += c;
    }
    // fully reduce
    let mut c = h[1] >> 26;
    h[1] &= MASK;
    for i in 2..5 {
        h[i] += c;
        c = h[i] >> 26;
        h[i] &= MASK;
    }
    h[0] += c * 5;
    c = h[0] >> 26;
    h[0] &= MASK;
    h[1] += c;
    // h - p, and take it if h >= p
    let mut g = [0u64; 5];
    g[0] = h[0] + 5;
    c = g[0] >> 26;
    g[0] &= MASK;
    for i in 1..5 {
        g[i] = h[i] + c;
        c = g[i] >> 26;
        g[i] &= MASK;
    }
    // g[4] has wrapped below zero if h < p: then its carry out of bit 130 is 0
    let take_g = c; // 1 when h + 5 reached 2^130, that is h >= p
    let mask = take_g.wrapping_sub(1); // all ones if h < p
    for i in 0..5 {
        h[i] = (h[i] & mask) | (g[i] & !mask);
    }
    let h0 = (h[0] | h[1] << 26) & 0xffff_ffff;
    let h1 = (h[1] >> 6 | h[2] << 20) & 0xffff_ffff;
    let h2 = (h[2] >> 12 | h[3] << 14) & 0xffff_ffff;
    let h3 = (h[3] >> 18 | h[4] << 8) & 0xffff_ffff;
    let mut f = h0 + le(key, 16);
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&(f as u32).to_le_bytes());
    f = h1 + le(key, 20) + (f >> 32);
    out[4..8].copy_from_slice(&(f as u32).to_le_bytes());
    f = h2 + le(key, 24) + (f >> 32);
    out[8..12].copy_from_slice(&(f as u32).to_le_bytes());
    f = h3 + le(key, 28) + (f >> 32);
    out[12..16].copy_from_slice(&(f as u32).to_le_bytes());
    out
}

// ------------------------------------------- ChaCha20-Poly1305 (RFC 8439)

fn aead_tag(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], ciphertext: &[u8]) -> [u8; 16] {
    let mut one_time = [0u8; 32];
    one_time.copy_from_slice(&chacha_block(key, 0, nonce)[..32]);
    let mut data = Vec::new();
    for part in [aad, ciphertext] {
        data.extend_from_slice(part);
        data.resize(data.len().div_ceil(16) * 16, 0);
    }
    data.extend_from_slice(&(aad.len() as u64).to_le_bytes());
    data.extend_from_slice(&(ciphertext.len() as u64).to_le_bytes());
    poly1305(&one_time, &data)
}

/// Encrypts `data` in place and returns the tag.
pub fn seal(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], data: &mut [u8]) -> [u8; 16] {
    chacha_xor(key, nonce, 1, data);
    aead_tag(key, nonce, aad, data)
}

/// Checks the tag and decrypts in place; false (and the data untouched) if it does not match.
pub fn open(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], data: &mut [u8], tag: &[u8; 16]) -> bool {
    let expected = aead_tag(key, nonce, aad, data);
    let mut difference = 0u8;
    for (a, b) in expected.iter().zip(tag) {
        difference |= a ^ b;
    }
    if difference != 0 {
        return false;
    }
    chacha_xor(key, nonce, 1, data);
    true
}
