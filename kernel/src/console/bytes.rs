//! Program output as text: bytes that are not UTF-8 survive pipes and `>` as raw characters.

use alloc::vec::Vec;

/// Raw bytes that are not UTF-8 travel through captured text as characters in the private use
/// area U+F700..U+F7FF, so that a program's binary output survives pipes and `>` unchanged.
pub(super) const RAW_BASE: u32 = 0xF700;

/// Bytes to text: valid UTF-8 as it is, every other byte as a raw character.
pub fn text_from_bytes(mut bytes: &[u8]) -> alloc::string::String {
    let mut out = alloc::string::String::new();
    loop {
        match core::str::from_utf8(bytes) {
            Ok(valid) => {
                push_text(&mut out, valid);
                return out;
            }
            Err(e) => {
                let (valid, rest) = bytes.split_at(e.valid_up_to());
                push_text(&mut out, unsafe { core::str::from_utf8_unchecked(valid) });
                let bad = e.error_len().unwrap_or(rest.len());
                for &b in &rest[..bad] {
                    out.push(char::from_u32(RAW_BASE + b as u32).unwrap_or('?'));
                }
                bytes = &rest[bad..];
            }
        }
    }
}

/// Text, except that control characters (other than a line end) become raw bytes: they must not act on the screen.
fn push_text(out: &mut alloc::string::String, text: &str) {
    let mut buffer = [0u8; 4];
    for c in text.chars() {
        if c.is_control() && c != '\n' {
            for &b in c.encode_utf8(&mut buffer).as_bytes() {
                out.push(char::from_u32(RAW_BASE + b as u32).unwrap_or('?'));
            }
        } else {
            out.push(c);
        }
    }
}

/// Text back to bytes: raw characters become the byte they stand for.
pub fn text_to_bytes(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut buffer = [0u8; 4];
    for c in text.chars() {
        match c as u32 {
            n @ RAW_BASE..=0xF7FF => out.push((n - RAW_BASE) as u8),
            _ => out.extend_from_slice(c.encode_utf8(&mut buffer).as_bytes()),
        }
    }
    out
}
