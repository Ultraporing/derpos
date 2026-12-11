//! AES-CCM (NIST SP 800-38C, RFC 3610): counter mode with a CBC-MAC. BitLocker wraps its keys with it (12-byte
//! nonce, 16-byte tag, no associated data). The tag is checked in constant time before any plaintext is given out;
//! a wrong tag leaves the buffer zeroed.

use super::aes::{Aes, BLOCK};

/// The counter block `i` (flags = q - 1, the nonce, `i` in the last q bytes).
fn counter(nonce: &[u8], i: u64) -> [u8; BLOCK] {
    let q = 15 - nonce.len();
    let mut block = [0u8; BLOCK];
    block[0] = (q - 1) as u8;
    block[1..1 + nonce.len()].copy_from_slice(nonce);
    let count = i.to_be_bytes();
    let take = q.min(8);
    block[BLOCK - take..].copy_from_slice(&count[8 - take..]);
    block
}

/// XORs the key stream from counter 1 on into `data`.
fn ctr(aes: &Aes, nonce: &[u8], data: &mut [u8]) {
    for (n, chunk) in data.chunks_mut(BLOCK * 16).enumerate() {
        let mut stream = [[0u8; BLOCK]; 16];
        let blocks = chunk.len().div_ceil(BLOCK);
        for (k, s) in stream.iter_mut().enumerate().take(blocks) {
            *s = counter(nonce, (n * 16 + k + 1) as u64);
        }
        aes.encrypt_blocks(&mut stream[..blocks]);
        for (d, s) in chunk.iter_mut().zip(stream.as_flattened()) {
            *d ^= s;
        }
        stream = [[0; BLOCK]; 16];
        core::hint::black_box(&stream);
    }
}

/// The CBC-MAC over B0, the encoded associated data and the plaintext (both zero padded), not yet encrypted.
fn mac(aes: &Aes, nonce: &[u8], aad: &[u8], plain: &[u8], tag_len: usize) -> [u8; BLOCK] {
    let q = 15 - nonce.len();
    let mut x = [0u8; BLOCK];
    x[0] = (u8::from(!aad.is_empty()) << 6) | (((tag_len - 2) / 2) as u8) << 3 | (q - 1) as u8;
    x[1..1 + nonce.len()].copy_from_slice(nonce);
    let length = (plain.len() as u64).to_be_bytes();
    let take = q.min(8);
    x[BLOCK - take..].copy_from_slice(&length[8 - take..]);
    let step = |x: &mut [u8; BLOCK], block: &[u8]| {
        x.iter_mut().zip(block).for_each(|(a, b)| *a ^= b);
        aes.encrypt_blocks(core::slice::from_mut(x));
    };
    aes.encrypt_blocks(core::slice::from_mut(&mut x));
    if !aad.is_empty() {
        // a length below 0xFF00 in two bytes (longer associated data is not needed here)
        let mut first = [0u8; BLOCK];
        first[..2].copy_from_slice(&(aad.len() as u16).to_be_bytes());
        let n = aad.len().min(BLOCK - 2);
        first[2..2 + n].copy_from_slice(&aad[..n]);
        step(&mut x, &first);
        for chunk in aad[n..].chunks(BLOCK) {
            let mut block = [0u8; BLOCK];
            block[..chunk.len()].copy_from_slice(chunk);
            step(&mut x, &block);
        }
    }
    for chunk in plain.chunks(BLOCK) {
        let mut block = [0u8; BLOCK];
        block[..chunk.len()].copy_from_slice(chunk);
        step(&mut x, &block);
        block.fill(0);
        core::hint::black_box(&block);
    }
    x
}

/// The tag: the MAC encrypted with counter block 0.
fn tag_of(aes: &Aes, nonce: &[u8], mac: [u8; BLOCK]) -> [u8; BLOCK] {
    let mut s0 = [counter(nonce, 0)];
    aes.encrypt_blocks(&mut s0);
    core::array::from_fn(|i| mac[i] ^ s0[0][i])
}

fn valid(nonce: &[u8], aad: &[u8], tag_len: usize) -> bool {
    (7..=13).contains(&nonce.len()) && matches!(tag_len, 4 | 6 | 8 | 10 | 12 | 14 | 16) && aad.len() < 0xFF00
}

/// Encrypts `data` in place and writes the tag (4 to 16 bytes, its length is the tag length). False for a nonce
/// outside 7..=13 bytes or a tag length CCM does not have.
pub fn seal(aes: &Aes, nonce: &[u8], aad: &[u8], data: &mut [u8], tag: &mut [u8]) -> bool {
    if !valid(nonce, aad, tag.len()) || (data.len() as u64) >> (8 * (15 - nonce.len()).min(7)) != 0 {
        return false;
    }
    let full = tag_of(aes, nonce, mac(aes, nonce, aad, data, tag.len()));
    tag.copy_from_slice(&full[..tag.len()]);
    ctr(aes, nonce, data);
    true
}

/// Decrypts `data` in place if `tag` is right (compared in constant time); otherwise `data` is zeroed and false is
/// returned.
pub fn open(aes: &Aes, nonce: &[u8], aad: &[u8], data: &mut [u8], tag: &[u8]) -> bool {
    if !valid(nonce, aad, tag.len()) || (data.len() as u64) >> (8 * (15 - nonce.len()).min(7)) != 0 {
        data.fill(0);
        return false;
    }
    ctr(aes, nonce, data);
    let full = tag_of(aes, nonce, mac(aes, nonce, aad, data, tag.len()));
    let difference = full.iter().zip(tag).fold(0u8, |d, (a, b)| d | (a ^ b));
    if core::hint::black_box(difference) != 0 {
        data.fill(0);
        core::hint::black_box(&data);
        return false;
    }
    true
}

fn hex(text: &str) -> alloc::vec::Vec<u8> {
    let digit = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
    text.as_bytes().chunks_exact(2).map(|p| digit(p[0]) << 4 | digit(p[1])).collect()
}

/// SP 800-38C appendix C examples 1 to 3 and RFC 3610 packet vector 1: sealed, opened, and a changed byte refused.
pub fn selftest() -> bool {
    let cases: [(&str, &str, &str, &str, &str); 4] = [
        ("404142434445464748494a4b4c4d4e4f", "10111213141516", "0001020304050607", "20212223", "7162015b4dac255d"),
        (
            "404142434445464748494a4b4c4d4e4f",
            "1011121314151617",
            "000102030405060708090a0b0c0d0e0f",
            "202122232425262728292a2b2c2d2e2f",
            "d2a1f0e051ea5f62081a7792073d593d1fc64fbfaccd",
        ),
        (
            "404142434445464748494a4b4c4d4e4f",
            "101112131415161718191a1b",
            "000102030405060708090a0b0c0d0e0f10111213",
            "202122232425262728292a2b2c2d2e2f3031323334353637",
            "e3b201a9f5b71a7a9b1ceaeccd97e70b6176aad9a4428aa5484392fbc1b09951",
        ),
        (
            "c0c1c2c3c4c5c6c7c8c9cacbcccdcecf",
            "00000003020100a0a1a2a3a4a5",
            "0001020304050607",
            "08090a0b0c0d0e0f101112131415161718191a1b1c1d1e",
            "588c979a61c663d2f066d0c2c0f989806d5f6b61dac38417e8d12cfdf926e0",
        ),
    ];
    cases.iter().all(|&(key, nonce, aad, plain, sealed)| {
        let (key, nonce, aad, plain, sealed) = (hex(key), hex(nonce), hex(aad), hex(plain), hex(sealed));
        let Some(aes) = Aes::new(&key) else { return false };
        let (mut data, mut tag) = (plain.clone(), alloc::vec![0u8; sealed.len() - plain.len()]);
        let sealed_ok = seal(&aes, &nonce, &aad, &mut data, &mut tag)
            && data[..] == sealed[..plain.len()]
            && tag[..] == sealed[plain.len()..];
        let opened = open(&aes, &nonce, &aad, &mut data, &tag) && data == plain;
        let mut bad = sealed[..plain.len()].to_vec();
        bad[0] ^= 1;
        let refused = !open(&aes, &nonce, &aad, &mut bad, &tag) && bad.iter().all(|&b| b == 0);
        sealed_ok && opened && refused
    })
}
