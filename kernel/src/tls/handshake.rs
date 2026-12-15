//! The handshake: ClientHello, the server's messages, its certificate chain and proof of key, the keys.

use super::roots::all_roots;
use super::{Keys, Reader, Result, Session, alert_text, read_record};
use crate::crypto::ecdsa::{self, Curve};
use crate::crypto::hash::Hash;
use crate::crypto::hkdf::{expand_label, hkdf_extract};
use crate::crypto::hmac::hmac_sha256;
use crate::crypto::sha256::{Sha256, sha256};
use crate::crypto::x509::{self, Certificate, Key};
use crate::crypto::{rsa, x25519};
use crate::{net, rng};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub(super) fn handshake_header(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut message = alloc::vec![kind, (body.len() >> 16) as u8, (body.len() >> 8) as u8, body.len() as u8];
    message.extend_from_slice(body);
    message
}

fn client_hello(host: &str, public: &[u8; 32]) -> Vec<u8> {
    let extension = |kind: u16, data: &[u8]| {
        let mut e = kind.to_be_bytes().to_vec();
        e.extend_from_slice(&(data.len() as u16).to_be_bytes());
        e.extend_from_slice(data);
        e
    };
    let mut extensions = Vec::new();
    let mut name = alloc::vec![0u8];
    name.extend_from_slice(&(host.len() as u16).to_be_bytes());
    name.extend_from_slice(host.as_bytes());
    let mut list = (name.len() as u16).to_be_bytes().to_vec();
    list.extend_from_slice(&name);
    extensions.extend(extension(0, &list)); // server_name
    extensions.extend(extension(10, &[0, 2, 0, 0x1D])); // supported_groups: x25519
    extensions.extend(extension(13, &[0, 8, 4, 3, 5, 3, 8, 4, 8, 5])); // signature_algorithms
    extensions.extend(extension(50, &[0, 12, 4, 1, 5, 1, 4, 3, 5, 3, 8, 4, 8, 5])); // for the certificates
    extensions.extend(extension(43, &[2, 3, 4])); // supported_versions: 1.3
    let mut share = alloc::vec![0, 36, 0, 0x1D, 0, 32];
    share.extend_from_slice(public);
    extensions.extend(extension(51, &share)); // key_share
    let mut body = alloc::vec![3, 3];
    body.extend_from_slice(&rng::bytes::<32>());
    body.push(32);
    body.extend_from_slice(&rng::bytes::<32>()); // session id, for middleboxes
    body.extend_from_slice(&[0, 2, 0x13, 0x03, 1, 0]); // one suite, no compression
    body.extend_from_slice(&(extensions.len() as u16).to_be_bytes());
    body.extend_from_slice(&extensions);
    handshake_header(1, &body)
}

/// The message of a handshake that arrives in pieces, one at a time.
fn next_message(
    socket: net::Socket,
    inbuf: &mut Vec<u8>,
    pending: &mut Vec<u8>,
    keys: &mut Option<&mut Keys>,
) -> Result<Vec<u8>> {
    loop {
        if pending.len() >= 4 {
            let length = (pending[1] as usize) << 16 | (pending[2] as usize) << 8 | pending[3] as usize;
            if pending.len() >= 4 + length {
                return Ok(pending.drain(..4 + length).collect());
            }
        }
        let (header, body) = read_record(socket, inbuf)?;
        match (header[0], keys.as_deref_mut()) {
            (20, _) => {} // change cipher spec, only for middleboxes
            (21, _) => return Err(alert_text(&body)),
            (22, None) => pending.extend_from_slice(&body),
            (23, Some(keys)) => match keys.decrypt(&header, &body)? {
                (22, data) => pending.extend_from_slice(&data),
                (21, data) => return Err(alert_text(&data)),
                _ => return Err("unexpected data during the handshake".into()),
            },
            _ => return Err("unexpected record during the handshake".into()),
        }
    }
}

fn signed_content(transcript: &[u8; 32]) -> Vec<u8> {
    let mut content = alloc::vec![0x20u8; 64];
    content.extend_from_slice(b"TLS 1.3, server CertificateVerify");
    content.push(0);
    content.extend_from_slice(transcript);
    content
}

fn check_certificate_verify(chain_leaf: &[u8], scheme: u16, signature: &[u8], transcript: &[u8; 32]) -> Result<()> {
    let leaf = Certificate::parse(chain_leaf).ok_or("damaged certificate")?;
    let content = signed_content(transcript);
    let ok = match (scheme, leaf.key) {
        (0x0403, Key::Ec { curve: Curve::P256, point }) => {
            ecdsa::verify(Curve::P256, point, &Hash::Sha256.digest(&content), signature)
        }
        (0x0503, Key::Ec { curve: Curve::P384, point }) => {
            ecdsa::verify(Curve::P384, point, &Hash::Sha384.digest(&content), signature)
        }
        (0x0804, Key::Rsa { modulus, exponent }) => {
            rsa::verify_pss(Hash::Sha256, modulus, exponent, &Hash::Sha256.digest(&content), signature)
        }
        (0x0805, Key::Rsa { modulus, exponent }) => {
            rsa::verify_pss(Hash::Sha384, modulus, exponent, &Hash::Sha384.digest(&content), signature)
        }
        _ => return Err(format!("unsupported signature type {scheme:04x}")),
    };
    if ok { Ok(()) } else { Err("the server's proof of its key is wrong".into()) }
}

pub(super) fn handshake(socket: net::Socket, host: &str, now: u64) -> Result<Session> {
    let secret = rng::bytes::<32>();
    let public = x25519::x25519_public(&secret);
    let hello = client_hello(host, &public);
    let mut transcript = Sha256::new();
    transcript.update(&hello);
    let mut record = alloc::vec![22, 3, 1];
    record.extend_from_slice(&(hello.len() as u16).to_be_bytes());
    record.extend_from_slice(&hello);
    net::tcp_send(socket, &record).map_err(String::from)?;

    let (mut inbuf, mut pending) = (Vec::new(), Vec::new());
    let server_hello = next_message(socket, &mut inbuf, &mut pending, &mut None)?;
    if server_hello[0] != 2 {
        return Err("the server did not answer with a ServerHello".into());
    }
    transcript.update(&server_hello);
    let mut r = Reader(&server_hello[4..]);
    r.take(2)?; // version 1.2 on the wire
    let random = r.take(32)?;
    if random
        == [
            0xCF, 0x21, 0xAD, 0x74, 0xE5, 0x9A, 0x61, 0x11, 0xBE, 0x1D, 0x8C, 0x02, 0x1E, 0x65, 0xB8, 0x91, 0xC2, 0xA2,
            0x11, 0x16, 0x7A, 0xBB, 0x8C, 0x5E, 0x07, 0x9E, 0x09, 0xE2, 0xC8, 0xA8, 0x33, 0x9C,
        ]
    {
        return Err("the server asked for another key exchange group (HelloRetryRequest), not supported".into());
    }
    r.part(1)?; // session id
    if r.number(2)? != 0x1303 {
        return Err("the server chose another cipher suite".into());
    }
    r.take(1)?; // compression
    let mut extensions = Reader(r.part(2)?);
    let (mut version, mut server_share) = (0, None);
    while !extensions.0.is_empty() {
        let kind = extensions.number(2)?;
        let data = extensions.part(2)?;
        match kind {
            43 => {
                version =
                    (data.first().copied().unwrap_or(0) as usize) << 8 | data.get(1).copied().unwrap_or(0) as usize
            }
            51 => {
                let mut share = Reader(data);
                if share.number(2)? == 0x1D {
                    server_share = Some(<[u8; 32]>::try_from(share.part(2)?).map_err(|_| "bad key share")?);
                }
            }
            _ => {}
        }
    }
    if version != 0x0304 {
        return Err("the server does not speak TLS 1.3".into());
    }
    let server_public = server_share.ok_or("the server sent no key")?;
    let shared = x25519::x25519(&secret, &server_public);
    if shared == [0u8; 32] {
        return Err("a bad key from the server".into());
    }

    let empty_hash = sha256(b"");
    let early = hkdf_extract(&[], &[0u8; 32]);
    let derived = expand_label(&early, "derived", &empty_hash, 32);
    let handshake_secret = hkdf_extract(&derived, &shared);
    let hello_hash = transcript.clone().finish();
    let client_hs = expand_label(&handshake_secret, "c hs traffic", &hello_hash, 32);
    let server_hs = expand_label(&handshake_secret, "s hs traffic", &hello_hash, 32);
    let mut server_keys = Keys::from_secret(&server_hs);
    let mut client_keys = Keys::from_secret(&client_hs);

    let mut chain: Vec<Vec<u8>> = Vec::new();
    let mut verified = false;
    let mut certificate_hash = [0u8; 32];
    let finished_hash;
    loop {
        let message = next_message(socket, &mut inbuf, &mut pending, &mut Some(&mut server_keys))?;
        match message[0] {
            8 => transcript.update(&message), // EncryptedExtensions
            11 => {
                let mut r = Reader(&message[4..]);
                r.part(1)?; // request context
                let mut list = Reader(r.part(3)?);
                while !list.0.is_empty() {
                    chain.push(list.part(3)?.to_vec());
                    list.part(2)?; // extensions of the entry
                }
                transcript.update(&message);
                certificate_hash = transcript.clone().finish();
                let refs: Vec<&[u8]> = chain.iter().map(Vec::as_slice).collect();
                let roots = all_roots();
                let root_refs: Vec<&[u8]> = roots.iter().map(Vec::as_slice).collect();
                x509::verify_chain(&refs, host, now, &root_refs).map_err(|e| {
                    let chain_text: Vec<String> = refs.iter().map(|c| x509::describe(c)).collect();
                    format!("{e}: {}", chain_text.join(" <- "))
                })?;
            }
            15 => {
                let mut r = Reader(&message[4..]);
                let scheme = r.number(2)? as u16;
                let signature = r.part(2)?;
                let leaf = chain.first().ok_or("the server sent no certificate")?;
                check_certificate_verify(leaf, scheme, signature, &certificate_hash)?;
                verified = true;
                transcript.update(&message);
            }
            20 => {
                if !verified {
                    return Err("the server did not prove that it owns the certificate".into());
                }
                let expected =
                    hmac_sha256(&expand_label(&server_hs, "finished", &[], 32), &transcript.clone().finish());
                let given = &message[4..];
                let difference = expected.iter().zip(given).fold(0u8, |d, (a, b)| d | (a ^ b));
                if given.len() != 32 || difference != 0 {
                    return Err("the server's Finished message is wrong".into());
                }
                transcript.update(&message);
                finished_hash = transcript.clone().finish();
                break;
            }
            13 => return Err("the server asks for a client certificate, not supported".into()),
            other => return Err(format!("unexpected handshake message {other}")),
        }
    }

    // our Finished, then application keys
    let verify = hmac_sha256(&expand_label(&client_hs, "finished", &[], 32), &finished_hash);
    let finished = handshake_header(20, &verify);
    let mut out = alloc::vec![20, 3, 3, 0, 1, 1]; // a dummy change cipher spec
    out.extend_from_slice(&client_keys.encrypt(22, &finished));
    net::tcp_send(socket, &out).map_err(String::from)?;
    let derived = expand_label(&handshake_secret, "derived", &empty_hash, 32);
    let master = hkdf_extract(&derived, &[0u8; 32]);
    let client_ap = expand_label(&master, "c ap traffic", &finished_hash, 32);
    let server_ap = expand_label(&master, "s ap traffic", &finished_hash, 32);
    Ok(Session {
        socket,
        send: Keys::from_secret(&client_ap),
        receive: Keys::from_secret(&server_ap),
        send_secret: client_ap,
        receive_secret: server_ap,
        inbuf,
        plain: Vec::new(),
        closed: false,
    })
}
