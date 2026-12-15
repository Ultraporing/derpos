//! RSA signature checks: PKCS#1 v1.5 (RFC 8017 8.2) and PSS with SHA-256 (9.1.2).
//! Only public key operations; the numbers are public.

use super::bignum::Field;
use super::hash::Hash;
use alloc::vec::Vec;

/// DigestInfo prefixes of the hash functions certificates use.
pub const SHA256_PREFIX: &[u8] =
    &[0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00, 0x04, 0x20];
pub const SHA384_PREFIX: &[u8] =
    &[0x30, 0x41, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02, 0x05, 0x00, 0x04, 0x30];
pub const SHA512_PREFIX: &[u8] =
    &[0x30, 0x51, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03, 0x05, 0x00, 0x04, 0x40];

/// Longer keys are refused: the work grows with the square of the length and the other side chooses it.
const MAX_BITS: usize = 8192;

/// signature^e mod n as k bytes. None if the key or signature has a wrong size.
fn public_operation(modulus: &[u8], exponent: &[u8], signature: &[u8]) -> Option<(Vec<u8>, usize)> {
    let start = modulus.iter().position(|&b| b != 0)?;
    let modulus = &modulus[start..];
    let bits = (modulus.len() - 1) * 8 + (8 - modulus[0].leading_zeros() as usize);
    if !(2048..=MAX_BITS).contains(&bits)
        || signature.len() != modulus.len()
        || exponent.is_empty()
        || exponent.len() > 4
    {
        return None; // neither short nor huge keys are accepted
    }
    let field = Field::new(modulus)?;
    let s = field.from_bytes_exact(signature)?;
    let m = field.pow(&s, exponent);
    let full = field.to_bytes(&m); // whole limbs: drop the padding, the result is as long as n
    Some((full[full.len() - modulus.len()..].to_vec(), bits))
}

/// RSASSA-PKCS1-v1_5 over a digest made with the hash that `prefix` names.
pub fn verify_pkcs1(modulus: &[u8], exponent: &[u8], prefix: &[u8], digest: &[u8], signature: &[u8]) -> bool {
    let Some((em, _)) = public_operation(modulus, exponent, signature) else { return false };
    let tail = prefix.len() + digest.len();
    if em.len() < tail + 11 {
        return false;
    }
    let pad = em.len() - tail - 3;
    let mut expected = alloc::vec![0x00, 0x01];
    expected.extend(core::iter::repeat_n(0xFF, pad));
    expected.push(0x00);
    expected.extend_from_slice(prefix);
    expected.extend_from_slice(digest);
    em == expected
}

fn mgf1(hash: Hash, seed: &[u8], length: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut counter = 0u32;
    while out.len() < length {
        let mut block = seed.to_vec();
        block.extend_from_slice(&counter.to_be_bytes());
        out.extend_from_slice(&hash.digest(&block));
        counter += 1;
    }
    out.truncate(length);
    out
}

/// RSASSA-PSS with MGF1 of the same hash and a salt as long as the hash, over a message hash.
pub fn verify_pss(hash: Hash, modulus: &[u8], exponent: &[u8], message_hash: &[u8], signature: &[u8]) -> bool {
    let h_len = hash.len();
    if message_hash.len() != h_len {
        return false;
    }
    let Some((full, bits)) = public_operation(modulus, exponent, signature) else { return false };
    let em_bits = bits - 1;
    let em_len = em_bits.div_ceil(8);
    if full.len() < em_len || full[..full.len() - em_len].iter().any(|&b| b != 0) {
        return false;
    }
    let em = &full[full.len() - em_len..];
    if em_len < 2 * h_len + 2 || em[em_len - 1] != 0xBC {
        return false;
    }
    let (masked, rest) = em.split_at(em_len - h_len - 1);
    let h = &rest[..h_len];
    let unused = 8 * em_len - em_bits;
    if unused > 0 && masked[0] >> (8 - unused) != 0 {
        return false;
    }
    let mut db: Vec<u8> = masked.iter().zip(mgf1(hash, h, masked.len())).map(|(a, b)| a ^ b).collect();
    if unused > 0 {
        db[0] &= 0xFF >> unused;
    }
    let split = db.len() - h_len - 1;
    if db[..split].iter().any(|&b| b != 0) || db[split] != 1 {
        return false;
    }
    let mut m = alloc::vec![0u8; 8];
    m.extend_from_slice(message_hash);
    m.extend_from_slice(&db[split + 1..]);
    hash.digest(&m) == h
}
