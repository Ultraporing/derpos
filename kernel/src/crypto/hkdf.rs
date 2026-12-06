//! HKDF (RFC 5869) with HMAC-SHA256, and the TLS 1.3 label expansion (RFC 8446 7.1).

use super::hmac::hmac_sha256;
use alloc::vec::Vec;

pub fn hkdf_extract(salt: &[u8], input: &[u8]) -> [u8; 32] {
    hmac_sha256(if salt.is_empty() { &[0; 32] } else { salt }, input)
}

pub fn hkdf_expand(prk: &[u8], info: &[u8], length: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(length);
    let mut previous: Vec<u8> = Vec::new();
    let mut counter = 1u8;
    while out.len() < length {
        let mut data = previous.clone();
        data.extend_from_slice(info);
        data.push(counter);
        previous = hmac_sha256(prk, &data).to_vec();
        out.extend_from_slice(&previous);
        counter += 1;
    }
    out.truncate(length);
    out
}

/// TLS 1.3 HKDF-Expand-Label.
pub fn expand_label(secret: &[u8], label: &str, context: &[u8], length: usize) -> Vec<u8> {
    let mut info = Vec::new();
    info.extend_from_slice(&(length as u16).to_be_bytes());
    info.push((6 + label.len()) as u8);
    info.extend_from_slice(b"tls13 ");
    info.extend_from_slice(label.as_bytes());
    info.push(context.len() as u8);
    info.extend_from_slice(context);
    hkdf_expand(secret, &info, length)
}
