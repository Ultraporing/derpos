//! Known-answer tests for the TLS building blocks, run by `selftest`.

use super::chacha20poly1305::{chacha_block, open, poly1305, seal};
use super::ecdsa::{self, Curve};
use super::hash::Hash;
use super::hkdf::{hkdf_expand, hkdf_extract};
use super::hmac::hmac_sha256;
use super::sha256::{Sha256, sha256};
use super::sha512::sha384;
use super::x25519::{x25519, x25519_public};
use super::{rsa, vectors, vectors_path as path, x509};
use alloc::vec::Vec;

fn hex(text: &str) -> Vec<u8> {
    let digits: Vec<u8> = text.bytes().filter(u8::is_ascii_hexdigit).collect();
    digits.chunks(2).map(|p| u8::from_str_radix(core::str::from_utf8(p).unwrap(), 16).unwrap()).collect()
}

fn hex32(text: &str) -> [u8; 32] {
    hex(text).try_into().unwrap()
}

/// Known answers from the standards (RFC 4231, 5869, 7748, 8439).
pub fn run() -> Vec<(&'static str, bool)> {
    let mut results = Vec::new();
    results.push((
        "SHA-256 of abc",
        sha256(b"abc").to_vec() == hex("ba7816bf 8f01cfea 414140de 5dae2223 b00361a3 96177a9c b410ff61 f20015ad"),
    ));
    let long = [b'a'; 1000];
    let mut pieces = Sha256::new();
    for chunk in long.chunks(37) {
        pieces.update(chunk);
    }
    results.push(("SHA-256 in pieces equals in one go", pieces.finish() == sha256(&long)));
    results.push((
        "HMAC-SHA256 (RFC 4231 case 1)",
        hmac_sha256(&[0x0b; 20], b"Hi There").to_vec()
            == hex("b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"),
    ));
    let prk = hkdf_extract(&hex("000102030405060708090a0b0c"), &[0x0b; 22]);
    results.push((
        "HKDF-SHA256 (RFC 5869 case 1)",
        prk.to_vec() == hex("077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5")
            && hkdf_expand(&prk, &hex("f0f1f2f3f4f5f6f7f8f9"), 42)
                == hex("3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"),
    ));
    let key: [u8; 32] = core::array::from_fn(|i| i as u8);
    let block = chacha_block(&key, 1, &hex("000000090000004a00000000").try_into().unwrap());
    results.push(("ChaCha20 block (RFC 8439 2.3.2)", block[..16] == hex("10f1e7e4d13b5915500fdd1fa32071c4")[..]));
    let poly_key = hex32("85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b");
    results.push((
        "Poly1305 (RFC 8439 2.5.2)",
        poly1305(&poly_key, b"Cryptographic Forum Research Group").to_vec() == hex("a8061dc1305136c6c22b8baf0c0127a9"),
    ));
    let nonce = [7u8; 12];
    let plain = b"Zeichen, die verschluesselt werden und wieder lesbar sein muessen.".to_vec();
    let mut data = plain.clone();
    let tag = seal(&key, &nonce, b"header", &mut data);
    let changed = data != plain;
    let mut wrong = data.clone();
    wrong[3] ^= 1;
    let rejected = !open(&key, &nonce, b"header", &mut wrong, &tag);
    let wrong_aad = !open(&key, &nonce, b"other", &mut data.clone(), &tag);
    let accepted = open(&key, &nonce, b"header", &mut data, &tag) && data == plain;
    results.push(("ChaCha20-Poly1305 seal, open, tamper detection", changed && rejected && wrong_aad && accepted));
    results.push((
        "X25519 (RFC 7748 5.2)",
        x25519(
            &hex32("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4"),
            &hex32("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c"),
        ) == hex32("c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552"),
    ));
    let alice = hex32("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
    let bob = hex32("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb");
    let shared = hex32("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
    results.push((
        "X25519 key exchange (RFC 7748 6.1)",
        x25519_public(&alice) == hex32("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a")
            && x25519(&alice, &x25519_public(&bob)) == shared
            && x25519(&bob, &x25519_public(&alice)) == shared,
    ));
    let message = hex(vectors::MESSAGE);
    let mut bad = message.clone();
    bad[22] ^= 1;
    let (digest, digest384) = (sha256(&message), sha384(&message));
    results.push(("SHA-384 of the test message", digest384.to_vec() == hex(vectors::SHA384_OF_MESSAGE)));
    let (point, sig256, sig384) = (hex(vectors::EC_PUBLIC), hex(vectors::EC_SIG_SHA256), hex(vectors::EC_SIG_SHA384));
    results.push((
        "ECDSA P-256 with SHA-256 and SHA-384 (OpenSSL signatures)",
        ecdsa::verify(Curve::P256, &point, &digest, &sig256) && ecdsa::verify(Curve::P256, &point, &digest384, &sig384),
    ));
    results.push((
        "ECDSA rejects a changed message, a changed signature and another key",
        !ecdsa::verify(Curve::P256, &point, &sha256(&bad), &sig256)
            && {
                let mut broken = sig256.clone();
                broken[10] ^= 1;
                !ecdsa::verify(Curve::P256, &point, &digest, &broken)
            }
            && {
                let mut other = point.clone();
                other[40] ^= 1;
                !ecdsa::verify(Curve::P256, &other, &digest, &sig256)
            },
    ));
    let (modulus, pkcs1, pss) =
        (hex(vectors::RSA_MODULUS), hex(vectors::RSA_PKCS1_SHA256), hex(vectors::RSA_PSS_SHA256));
    let e = [1, 0, 1];
    results.push((
        "RSA PKCS#1 v1.5 with SHA-256 (OpenSSL signature)",
        rsa::verify_pkcs1(&modulus, &e, rsa::SHA256_PREFIX, &digest, &pkcs1),
    ));
    results
        .push(("RSA-PSS with SHA-256 (OpenSSL signature)", rsa::verify_pss(Hash::Sha256, &modulus, &e, &digest, &pss)));
    results.push((
        "RSA rejects a changed message and mixed up schemes",
        !rsa::verify_pkcs1(&modulus, &e, rsa::SHA256_PREFIX, &sha256(&bad), &pkcs1)
            && !rsa::verify_pss(Hash::Sha256, &modulus, &e, &sha256(&bad), &pss)
            && !rsa::verify_pkcs1(&modulus, &e, rsa::SHA256_PREFIX, &digest, &pss)
            && !rsa::verify_pss(Hash::Sha256, &modulus, &e, &digest, &pkcs1),
    ));
    let (short_modulus, short_signature) = (hex(vectors::RSA_SHORT_MODULUS), hex(vectors::RSA_SHORT_PKCS1));
    results.push((
        "RSA refuses keys under 2048 bits",
        !rsa::verify_pkcs1(&short_modulus, &e, rsa::SHA256_PREFIX, &digest, &short_signature),
    ));
    let (odd_modulus, odd_signature) = (hex(vectors::RSA_ODD_MODULUS), hex(vectors::RSA_ODD_PKCS1));
    results.push((
        "RSA key length that is no multiple of 4 bytes",
        rsa::verify_pkcs1(&odd_modulus, &e, rsa::SHA256_PREFIX, &digest, &odd_signature),
    ));
    let digest384 = sha384(&message);
    results.push((
        "ECDSA P-384 with SHA-384 (OpenSSL signature)",
        ecdsa::verify(Curve::P384, &hex(vectors::EC384_PUBLIC), &digest384, &hex(vectors::EC384_SIG_SHA384)),
    ));
    results.push((
        "RSA-PSS with SHA-384 (OpenSSL signature)",
        rsa::verify_pss(Hash::Sha384, &hex(vectors::RSA2_MODULUS), &e, &digest384, &hex(vectors::RSA2_PSS_SHA384)),
    ));
    let der = |name: &str| hex(name);
    let (root1, inter1, leaf1) = (der(vectors::ROOT1_DER), der(vectors::INTER1_DER), der(vectors::LEAF1_DER));
    let (root2, leaf2, root3, leaf3) =
        (der(vectors::ROOT2_DER), der(vectors::LEAF2_DER), der(vectors::ROOT3_DER), der(vectors::LEAF3_DER));
    let short = der(vectors::LEAF1_SHORT_DER);
    let now = vectors::CERT_TIME;
    let check = |chain: &[&[u8]], host: &str, now: u64, roots: &[&[u8]]| x509::verify_chain(chain, host, now, roots);
    results.push((
        "certificates: EC chain with an intermediate, RSA chain, P-384 chain",
        check(&[&leaf1, &inter1], "test.derpos", now, &[&root1]).is_ok()
            && check(&[&leaf2], "test.derpos", now, &[&root2]).is_ok()
            && check(&[&leaf3], "test.derpos", now, &[&root3]).is_ok()
            && check(&[&leaf1, &inter1, &root1], "test.derpos", now, &[&root1]).is_ok(),
    ));
    results.push((
        "certificates: host names and wildcards",
        check(&[&leaf1, &inter1], "a.wild.derpos", now, &[&root1]).is_ok()
            && check(&[&leaf1, &inter1], "TEST.DERPOS", now, &[&root1]).is_ok()
            && check(&[&leaf1, &inter1], "wild.derpos", now, &[&root1]).is_err()
            && check(&[&leaf1, &inter1], "a.b.wild.derpos", now, &[&root1]).is_err()
            && check(&[&leaf1, &inter1], "evil.derpos", now, &[&root1]).is_err(),
    ));
    results.push((
        "certificates: unknown root, missing intermediate, wrong chain, expiry",
        check(&[&leaf1, &inter1], "test.derpos", now, &[&root2]).is_err()
            && check(&[&leaf1], "test.derpos", now, &[&root1]).is_err()
            && check(&[&leaf2, &inter1], "test.derpos", now, &[&root1]).is_err()
            && check(&[&leaf1, &inter1], "test.derpos", now + 100 * 366 * 86400, &[&root1]).is_err()
            && check(&[&short, &inter1], "test.derpos", now, &[&root1]).is_ok()
            && check(&[&short, &inter1], "test.derpos", now + 2 * 86400, &[&root1]).is_err(),
    ));
    let mut damaged = leaf1.clone();
    let last = damaged.len() - 5;
    damaged[last] ^= 1;
    results.push((
        "certificates: a changed byte and truncations are rejected",
        check(&[&damaged, &inter1], "test.derpos", now, &[&root1]).is_err()
            && (0..leaf1.len())
                .step_by(7)
                .all(|n| check(&[&leaf1[..n], &inter1], "test.derpos", now, &[&root1]).is_err()),
    ));
    let [root, named, mail, inside, outside, excluded, mailleaf, client, critical, plain] = [
        path::ROOT,
        path::NAMED,
        path::MAIL,
        path::INSIDE,
        path::OUTSIDE,
        path::EXCLUDED,
        path::MAILLEAF,
        path::CLIENT,
        path::CRITICAL,
        path::PLAIN,
    ]
    .map(hex);
    let under = |leaf: &[u8], ca: &[u8], host: &str| check(&[leaf, ca], host, path::TIME, &[&root]).is_ok();
    let alone = |leaf: &[u8]| check(&[leaf], "host.corp.derpos", path::TIME, &[&root]).is_ok();
    results.push((
        "certificates: an authority restricted to names and uses stays within them",
        under(&inside, &named, "host.corp.derpos")
            && !under(&outside, &named, "host.other.derpos")
            && !under(&excluded, &named, "a.secret.corp.derpos")
            && !under(&mailleaf, &mail, "host.corp.derpos")
            && alone(&plain)
            && !alone(&client)
            && !alone(&critical),
    ));
    results
}
