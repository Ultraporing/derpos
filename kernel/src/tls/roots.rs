//! The trusted root certificates: built in (`roots.bin`) and added with `trust`.

use super::{BUILT_IN, Result};
use crate::crypto::x509::Certificate;
use crate::sync::Lock;
use alloc::string::String;
use alloc::vec::Vec;

/// Roots added by the user, as DER.
static EXTRA_ROOTS: Lock<Vec<Vec<u8>>> = Lock::new(Vec::new());

/// Adds a trusted root certificate (DER or PEM).
pub fn trust(data: &[u8]) -> Result<()> {
    let der = if data.starts_with(b"-----BEGIN") { pem_to_der(data)? } else { data.to_vec() };
    Certificate::parse(&der).ok_or("this is not a certificate")?;
    EXTRA_ROOTS.lock().push(der);
    Ok(())
}

fn pem_to_der(data: &[u8]) -> Result<Vec<u8>> {
    let text = core::str::from_utf8(data).map_err(|_| "this is not a PEM file")?;
    let body: String = text.lines().filter(|l| !l.starts_with("-----")).flat_map(|l| l.trim().chars()).collect();
    let mut out = Vec::new();
    let (mut bits, mut count) = (0u32, 0);
    for c in body.bytes().take_while(|&c| c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err("bad PEM data".into()),
        };
        bits = bits << 6 | v as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    Ok(out)
}

pub fn root_count() -> usize {
    let mut count = EXTRA_ROOTS.lock().len();
    let mut rest = BUILT_IN;
    while rest.len() >= 4 {
        let n = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        rest = rest.get(4 + n..).unwrap_or(&[]);
        count += 1;
    }
    count
}

pub(super) fn all_roots() -> Vec<Vec<u8>> {
    let mut roots = EXTRA_ROOTS.lock().clone();
    let mut rest = BUILT_IN;
    while rest.len() >= 4 {
        let n = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        let Some(der) = rest.get(4..4 + n) else { break };
        roots.push(der.to_vec());
        rest = &rest[4 + n..];
    }
    roots
}
