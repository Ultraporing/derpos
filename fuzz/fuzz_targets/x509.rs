//! A server's certificate chain is hostile input: parsing, describing and checking it must not panic.
#![no_main]

use derpos_fuzz::crypto::x509;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    x509::describe(data);
    // the input as a chain of certificates, each behind its length, with itself as the trusted root
    let mut chain = Vec::new();
    let mut rest = data;
    while rest.len() > 2 && chain.len() < 4 {
        let length = usize::from(u16::from_be_bytes([rest[0], rest[1]])).min(rest.len() - 2);
        chain.push(&rest[2..2 + length]);
        rest = &rest[2 + length..];
    }
    let _ = x509::verify_chain(&chain, "test.derpos", 1_800_000_000, &chain);
});
