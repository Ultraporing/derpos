//! A server's certificate chain is hostile input: parsing, describing and checking it must not panic.
//! The input is a chain of certificates, each behind its length (2 bytes); `fuzz/seeds/x509` holds the test chains.
#![no_main]

use derpos_fuzz::crypto::{vectors, x509};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut chain = Vec::new();
    let mut rest = data;
    while rest.len() > 2 && chain.len() < 4 {
        let length = usize::from(u16::from_be_bytes([rest[0], rest[1]])).min(rest.len() - 2);
        chain.push(&rest[2..2 + length]);
        rest = &rest[2 + length..];
    }
    for certificate in &chain {
        x509::describe(certificate);
    }
    // the chain is its own set of trusted roots, so that the checks behind the root lookup are reached
    let _ = x509::verify_chain(&chain, "test.derpos", vectors::CERT_TIME, &chain);
});
