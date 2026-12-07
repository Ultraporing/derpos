//! Builds kernel/src/roots.bin from Mozilla's root list (https://curl.se/docs/caextract.html);
//! port of tools/make-roots.py.
//!
//! usage: derptool make-roots cacert.pem kernel/src/roots.bin
//!
//! Keeps the roots whose key DerpOS can check (RSA, ECDSA P-256 and P-384). The file is a sequence of
//! (4 byte big endian length, DER certificate). The list is Mozilla's, under the Mozilla Public License 2.0.
//! Like the Python original it asks the `openssl` command line tool to describe each certificate.

use super::common::*;
use std::io::Write;
use std::process::{Command, Stdio};

fn b64_decode(s: &str) -> R<Vec<u8>> {
    // like Python's b64decode: characters outside the alphabet are discarded; padding must be right
    let mut out = Vec::new();
    let (mut acc, mut bits, mut pad) = (0u32, 0, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                pad += 1;
                continue;
            }
            _ => continue,
        };
        if pad > 0 {
            return Err("invalid base64 data after padding".into());
        }
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    if bits >= 6 {
        return Err("incorrect base64 padding".into());
    }
    Ok(out)
}

fn describe(der: &[u8]) -> R<String> {
    let mut child = Command::new("openssl")
        .args(["x509", "-inform", "DER", "-noout", "-text", "-subject"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("openssl: {e}"))?;
    let mut stdin = child.stdin.take().unwrap();
    let data = der.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&data);
    });
    let out = child.wait_with_output().map_err(|e| format!("openssl: {e}"))?;
    let _ = writer.join();
    if !out.status.success() {
        return Err(format!("openssl failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn run(args: &[String]) -> R<i32> {
    if args.len() != 2 {
        return Err("usage: derptool make-roots cacert.pem kernel/src/roots.bin".into());
    }
    let raw = read_file(&args[0])?;
    let pem: String = raw.iter().filter(|b| b.is_ascii()).map(|&b| b as char).collect();
    let (begin, end) = ("-----BEGIN CERTIFICATE-----", "-----END CERTIFICATE-----");
    let mut blocks = Vec::new();
    let mut rest = pem.as_str();
    while let Some(a) = rest.find(begin) {
        let after = &rest[a + begin.len()..];
        let Some(b) = after.find(end) else { break };
        blocks.push(&after[..b]);
        rest = &after[b + end.len()..];
    }
    let (mut kept, mut skipped): (Vec<(String, Vec<u8>)>, Vec<(String, Vec<u8>)>) = (Vec::new(), Vec::new());
    for block in blocks {
        let der = b64_decode(&block.split_whitespace().collect::<String>())?;
        let text = describe(&der)?;
        let name = text
            .lines()
            .find_map(|l| l.find("subject=").map(|i| l[i + 8..].trim().to_string()))
            .ok_or("no subject in openssl output")?;
        let ok = if text.contains("rsaEncryption") {
            let i = text.find("Public-Key: (").ok_or("no key size in openssl output")? + 13;
            let bits: u32 = text[i..].split(' ').next().and_then(|n| n.parse().ok()).ok_or("bad key size")?;
            bits >= 2048
        } else {
            text.contains("prime256v1") || text.contains("secp384r1")
        };
        let target = if ok { &mut kept } else { &mut skipped };
        target.push((name, der));
    }
    let mut out = Vec::new();
    for (_, der) in &kept {
        out.extend_from_slice(&(der.len() as u32).to_be_bytes());
        out.extend_from_slice(der);
    }
    io(std::fs::write(&args[1], &out)).map_err(|e| format!("{}: {e}", args[1]))?;
    let names: String = skipped.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ");
    println!("{} roots kept, {} skipped ({})", kept.len(), skipped.len(), names.chars().take(300).collect::<String>());
    Ok(0)
}
