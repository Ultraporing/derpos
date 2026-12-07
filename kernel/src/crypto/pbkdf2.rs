//! PBKDF2-HMAC-SHA256 (RFC 8018). Slows down guessing of passwords: every guess costs `iterations` HMACs.
//! Known answers: RFC 7914 section 11 (checked in the selftest).

use super::hmac::HmacSha256;

/// Fills `out` with the derived key. The caller bounds `iterations` (zero is treated as one) and the length of
/// `out` (at most 32 * (2^32 - 1) bytes, anything longer is cut).
pub fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32, out: &mut [u8]) {
    // The key schedule of the HMAC is done once; every use starts from a copy.
    let keyed = HmacSha256::new(password);
    for (index, chunk) in out.chunks_mut(32).enumerate() {
        let Ok(block) = u32::try_from(index + 1) else { return };
        let mut mac = keyed.clone();
        mac.update(salt);
        mac.update(&block.to_be_bytes());
        let mut u = mac.finish();
        let mut t = u;
        for _ in 1..iterations {
            let mut mac = keyed.clone();
            mac.update(&u);
            u = mac.finish();
            t.iter_mut().zip(u).for_each(|(t, u)| *t ^= u);
        }
        chunk.copy_from_slice(&t[..chunk.len()]);
    }
}
