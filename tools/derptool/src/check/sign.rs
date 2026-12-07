//! Authenticode signing of a UEFI executable for Secure Boot (port of tools/sign_efi.py).
//!
//!     derptool sign-efi --key db.key --cert db.pem IN.EFI [-o OUT.EFI]
//!
//! Without -o the file is signed in place; an existing signature is replaced. The key is an unencrypted PEM RSA
//! key (PKCS#8 or PKCS#1), the certificate a PEM X.509 certificate. SHA-256, RSA PKCS#1 v1.5, DER and PEM are
//! implemented here (std only). The key is only held in memory, never printed or stored. The signing arithmetic is
//! not constant time: sign only on a machine you trust. See docs/secureboot.md.

use super::rsa::Big;
use super::sha256::sha256;

type R<T> = Result<T, String>;

// ---- DER ----

fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let body: Vec<u8> = parts.concat();
    let n = body.len();
    let mut out = vec![tag];
    if n < 128 {
        out.push(n as u8);
    } else {
        let size: Vec<u8> = n.to_be_bytes().iter().copied().skip_while(|b| *b == 0).collect();
        out.push(0x80 | size.len() as u8);
        out.extend(size);
    }
    out.extend(body);
    out
}

fn seq(parts: &[&[u8]]) -> Vec<u8> {
    der(0x30, parts)
}

fn octets(b: &[u8]) -> Vec<u8> {
    der(0x04, &[b])
}

fn oid(text: &str) -> Vec<u8> {
    let v: Vec<u64> = text.split('.').map(|x| x.parse().unwrap()).collect();
    let mut out = vec![(40 * v[0] + v[1]) as u8];
    for &(mut x) in &v[2..] {
        let mut chunk = vec![(x & 0x7F) as u8];
        x >>= 7;
        while x > 0 {
            chunk.push(0x80 | (x & 0x7F) as u8);
            x >>= 7;
        }
        chunk.reverse();
        out.extend(chunk);
    }
    der(0x06, &[&out])
}

/// The elements of a DER sequence body as (tag, body, whole element).
fn items(data: &[u8]) -> R<Vec<(u8, &[u8], &[u8])>> {
    let bad = || "malformed DER data".to_string();
    let (mut out, mut at) = (vec![], 0usize);
    while at < data.len() {
        let mut n = *data.get(at + 1).ok_or_else(bad)? as usize;
        let mut head = 2;
        if n & 0x80 != 0 {
            let cnt = n & 0x7F;
            if cnt == 0 || cnt > 4 {
                return Err(bad());
            }
            head += cnt;
            n = data.get(at + 2..at + head).ok_or_else(bad)?.iter().fold(0usize, |a, b| a << 8 | *b as usize);
        }
        let end = (at + head).checked_add(n).filter(|e| *e <= data.len()).ok_or_else(bad)?;
        out.push((data[at], &data[at + head..end], &data[at..end]));
        at = end;
    }
    Ok(out)
}

fn nth<T: Copy>(v: &[T], i: usize) -> R<T> {
    v.get(i).copied().ok_or_else(|| "malformed DER data".to_string())
}

fn null() -> Vec<u8> {
    vec![5, 0]
}
fn sha256_alg() -> Vec<u8> {
    seq(&[&oid("2.16.840.1.101.3.4.2.1"), &null()])
}
fn rsa_alg() -> Vec<u8> {
    seq(&[&oid("1.2.840.113549.1.1.1"), &null()])
}

// ---- PEM ----

fn base64(text: &str) -> R<Vec<u8>> {
    let (mut out, mut acc, mut bits) = (vec![], 0u32, 0);
    for c in text.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err("invalid base64 data".into()),
        } as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

pub fn pem(path: &str, kinds: &[&str]) -> R<(String, Vec<u8>)> {
    let raw = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let text = String::from_utf8_lossy(&raw);
    for kind in kinds {
        let (begin, end) = (format!("-----BEGIN {kind}-----"), format!("-----END {kind}-----"));
        if let Some(a) = text.find(&begin) {
            let rest = &text[a + begin.len()..];
            if let Some(b) = rest.find(&end) {
                return Ok((kind.to_string(), base64(&rest[..b]).map_err(|e| format!("{path}: {e}"))?));
            }
        }
    }
    Err(format!("{path}: no PEM block of type {}", kinds.join(" or ")))
}

pub struct Key {
    n: Big,
    e: Big,
    d: Big,
}

pub fn load_key(path: &str) -> R<Key> {
    let (kind, data) = pem(path, &["PRIVATE KEY", "RSA PRIVATE KEY"])?;
    let outer = items(&data)?;
    let mut fields = items(nth(&outer, 0)?.1)?;
    if kind == "PRIVATE KEY" {
        // PKCS#8 wraps PKCS#1
        let alg = nth(&fields, 1)?.2;
        let rsa_oid = oid("1.2.840.113549.1.1.1");
        if !alg.windows(rsa_oid.len()).any(|w| w == &rsa_oid[..]) {
            return Err(format!("{path}: not an RSA key"));
        }
        let inner = items(nth(&fields, 2)?.1)?;
        fields = items(nth(&inner, 0)?.1)?;
    }
    let n = Big::from_be(nth(&fields, 1)?.1);
    let e = Big::from_be(nth(&fields, 2)?.1);
    let d = Big::from_be(nth(&fields, 3)?.1);
    if n.is_zero() || d.is_zero() {
        return Err(format!("{path}: invalid RSA key"));
    }
    Ok(Key { n, e, d })
}

/// Returns the certificate, its issuer name and its serial number element.
pub fn load_cert(path: &str) -> R<(Vec<u8>, Vec<u8>, Vec<u8>)> {
    let cert = pem(path, &["CERTIFICATE"])?.1;
    let top = items(&cert)?;
    let body = items(nth(&top, 0)?.1)?;
    let mut tbs = items(nth(&body, 0)?.1)?;
    if nth(&tbs, 0)?.0 == 0xA0 {
        tbs.remove(0); // explicit version
    }
    Ok((cert.clone(), nth(&tbs, 2)?.2.to_vec(), nth(&tbs, 0)?.2.to_vec()))
}

/// PKCS#1 v1.5 with SHA-256.
fn rsa_sign(key: &Key, message: &[u8]) -> R<Vec<u8>> {
    let size = key.n.bit_length().div_ceil(8);
    let info = seq(&[&sha256_alg(), &octets(&sha256(message))]);
    if size < info.len() + 11 {
        return Err("key too small".into());
    }
    let mut block = vec![0u8, 1];
    block.extend(std::iter::repeat(0xFFu8).take(size - info.len() - 3));
    block.push(0);
    block.extend(&info);
    let m = Big::from_be(&block);
    let sig = m.modpow(&key.d, &key.n).ok_or("signing failed: unusable key")?;
    if sig.modpow(&key.e, &key.n).as_ref() != Some(&m) {
        return Err("signing failed: inconsistent key".into());
    }
    Ok(sig.to_be(size))
}

// ---- PE ----

fn u16at(b: &[u8], at: usize) -> R<u16> {
    b.get(at..at + 2).map(|s| u16::from_le_bytes(s.try_into().unwrap())).ok_or_else(|| "truncated PE file".to_string())
}
fn u32at(b: &[u8], at: usize) -> R<u32> {
    b.get(at..at + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap())).ok_or_else(|| "truncated PE file".to_string())
}

/// Offsets of the checksum and certificate directory entry, the header size and the sections (start, size).
fn layout(image: &[u8]) -> R<(usize, usize, usize, Vec<(usize, usize)>)> {
    if !image.starts_with(b"MZ") {
        return Err("not a PE file".into());
    }
    let pe = u32at(image, 0x3C)? as usize;
    if image.get(pe..pe + 4) != Some(b"PE\0\0") {
        return Err("not a PE file".into());
    }
    let count = u16at(image, pe + 6)? as usize;
    let optional_size = u16at(image, pe + 20)? as usize;
    let optional = pe + 24;
    if u16at(image, optional)? != 0x20B {
        return Err("not a PE32+ file".into());
    }
    if u32at(image, optional + 108)? < 5 {
        return Err("no certificate table entry in the PE header".into());
    }
    let header_size = u32at(image, optional + 60)? as usize;
    let mut sections = vec![];
    for i in 0..count {
        let at = optional + optional_size + 40 * i + 16;
        let (size, start) = (u32at(image, at)? as usize, u32at(image, at + 4)? as usize);
        if size != 0 {
            sections.push((start, size));
        }
    }
    sections.sort();
    Ok((optional + 64, optional + 112 + 4 * 8, header_size, sections))
}

/// The Authenticode digest of an image without a certificate table.
fn pe_hash(image: &[u8]) -> R<[u8; 32]> {
    let (checksum, directory, header_size, sections) = layout(image)?;
    let part = |a: usize, b: usize| &image[a.min(image.len())..b.min(image.len()).max(a.min(image.len()))];
    let mut h = super::sha256::Sha256::new();
    h.update(part(0, checksum));
    h.update(part(checksum + 4, directory));
    h.update(part(directory + 8, header_size));
    let mut done = header_size;
    for (start, size) in sections {
        if start != done || start + size > image.len() {
            return Err("unsupported section layout (gap, overlap or truncated file)".into());
        }
        h.update(&image[start..start + size]);
        done += size;
    }
    h.update(part(done, image.len()));
    Ok(h.finish())
}

fn strip(image: &mut Vec<u8>) -> R<()> {
    let directory = layout(image)?.1;
    let (start, size) = (u32at(image, directory)? as usize, u32at(image, directory + 4)? as usize);
    if size != 0 {
        if start + size != image.len() {
            return Err("existing signature is not at the end of the file".into());
        }
        image.truncate(start);
        image[directory..directory + 8].fill(0);
    }
    Ok(())
}

fn signature_block(digest: &[u8; 32], key: &Key, cert: &[u8], issuer: &[u8], serial: &[u8]) -> R<Vec<u8>> {
    let obsolete: Vec<u8> = "<<<Obsolete>>>".encode_utf16().flat_map(|u| u.to_be_bytes()).collect();
    let spc_indirect = oid("1.3.6.1.4.1.311.2.1.4");
    let pe_data = seq(&[&der(0x03, &[&[0]]), &der(0xA0, &[&der(0xA2, &[&der(0x80, &[&obsolete])])])]);
    let content = seq(&[&seq(&[&oid("1.3.6.1.4.1.311.2.1.15"), &pe_data]), &seq(&[&sha256_alg(), &octets(digest)])]);
    // The signed digest covers the value of the content, without tag and length.
    let value = items(&content)?[0].1;
    let mut attributes = vec![
        seq(&[&oid("1.2.840.113549.1.9.3"), &der(0x31, &[&spc_indirect])]),
        seq(&[&oid("1.2.840.113549.1.9.4"), &der(0x31, &[&octets(&sha256(value))])]),
    ];
    attributes.sort();
    let attrs: Vec<&[u8]> = attributes.iter().map(|a| &a[..]).collect();
    let one = der(2, &[&[1]]);
    let signature = rsa_sign(key, &der(0x31, &attrs))?;
    let signer = seq(&[
        &one,
        &seq(&[issuer, serial]),
        &sha256_alg(),
        &der(0xA0, &attrs), // signed as a SET, stored as [0]
        &rsa_alg(),
        &octets(&signature),
    ]);
    let signed = seq(&[&one, &der(0x31, &[&sha256_alg()]), &seq(&[&spc_indirect, &der(0xA0, &[&content])]), &der(0xA0, &[cert]), &der(0x31, &[&signer])]);
    Ok(seq(&[&oid("1.2.840.113549.1.7.2"), &der(0xA0, &[&signed])]))
}

pub fn sign(image: &[u8], key: &Key, cert: &[u8], issuer: &[u8], serial: &[u8]) -> R<Vec<u8>> {
    let mut image = image.to_vec();
    strip(&mut image)?;
    image.resize(image.len().next_multiple_of(8), 0);
    let mut block = signature_block(&pe_hash(&image)?, key, cert, issuer, serial)?;
    block.resize(block.len().next_multiple_of(8), 0);
    let mut table = ((8 + block.len()) as u32).to_le_bytes().to_vec();
    table.extend(0x0200u16.to_le_bytes()); // WIN_CERTIFICATE_REVISION_2_0
    table.extend(0x0002u16.to_le_bytes()); // WIN_CERT_TYPE_PKCS_SIGNED_DATA
    table.extend(block);
    let directory = layout(&image)?.1;
    let end = (image.len() as u32).to_le_bytes();
    image[directory..directory + 4].copy_from_slice(&end);
    image[directory + 4..directory + 8].copy_from_slice(&(table.len() as u32).to_le_bytes());
    image.extend(table);
    Ok(image)
}

/// Signs `source` into `target` with the PEM key and certificate files.
pub fn sign_file(key: &str, cert: &str, source: &str, target: &str) -> R<usize> {
    let key = load_key(key)?;
    let (cert, issuer, serial) = load_cert(cert)?;
    let image = std::fs::read(source).map_err(|e| format!("{source}: {e}"))?;
    let signed = sign(&image, &key, &cert, &issuer, &serial)?;
    std::fs::write(target, &signed).map_err(|e| format!("{target}: {e}"))?;
    Ok(signed.len())
}

pub fn run(args: &[String]) -> i32 {
    let (mut key, mut cert, mut image, mut output) = (None, None, None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let (name, inline) = match a.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v.to_string())),
            _ => (a.as_str(), None),
        };
        match name {
            "--key" | "--cert" | "-o" | "--output" => {
                let Some(v) = inline.or_else(|| it.next().cloned()) else {
                    eprintln!("sign-efi: {name} needs a value");
                    return 2;
                };
                match name {
                    "--key" => key = Some(v),
                    "--cert" => cert = Some(v),
                    _ => output = Some(v),
                }
            }
            s if !s.starts_with('-') && image.is_none() => image = Some(a.clone()),
            _ => {
                eprintln!("sign-efi: unknown argument {a:?}");
                return 2;
            }
        }
    }
    let (Some(key), Some(cert), Some(image)) = (key, cert, image) else {
        eprintln!("usage: derptool sign-efi --key db.key --cert db.pem IN.EFI [-o OUT.EFI]");
        return 2;
    };
    let target = output.unwrap_or_else(|| image.clone());
    match sign_file(&key, &cert, &image, &target) {
        Ok(n) => {
            println!("signed {target} ({n} bytes)");
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}
