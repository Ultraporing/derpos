//! X.509 certificates (RFC 5280) as far as TLS needs them: parse, check the
//! signatures along a chain up to a trusted root, validity times, the CA flag
//! and path length, the host name, what an authority is restricted to (name
//! constraints, extended key usage) and unknown critical extensions. Input is
//! untrusted.
//!
//! Not checked: revocation and policies. Those are limits of this
//! implementation, not of TLS.

mod limits;

use super::der;
use super::ecdsa::{self, Curve};
use super::hash::Hash;
use super::rsa;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq)]
pub enum Key<'a> {
    Rsa { modulus: &'a [u8], exponent: &'a [u8] },
    Ec { curve: Curve, point: &'a [u8] },
    Unsupported,
}

#[derive(Clone, Copy, PartialEq)]
enum Scheme {
    Pkcs1(Hash),
    Ecdsa(Hash),
    Unsupported,
}

pub struct Certificate<'a> {
    tbs: &'a [u8], // as signed, with its header
    scheme: Scheme,
    signature: &'a [u8],
    pub issuer: &'a [u8],
    pub subject: &'a [u8],
    pub key: Key<'a>,
    not_before: u64,
    not_after: u64,
    pub names: Vec<&'a [u8]>,
    pub is_ca: bool,
    path_length: Option<u64>,
    key_usage: Option<u8>,
    limits: limits::Limits<'a>,
}

const OID_RSA_ENCRYPTION: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01];
const OID_RSA_SHA256: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B];
const OID_RSA_SHA384: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0C];
const OID_RSA_SHA512: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0D];
const OID_ECDSA_SHA256: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02];
const OID_ECDSA_SHA384: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x03];
const OID_ECDSA_SHA512: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x04];
const OID_EC_KEY: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01];
const OID_P256: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07];
const OID_P384: &[u8] = &[0x2B, 0x81, 0x04, 0x00, 0x22];
const OID_SAN: &[u8] = &[0x55, 0x1D, 0x11];
const OID_BASIC: &[u8] = &[0x55, 0x1D, 0x13];
const OID_KEY_USAGE: &[u8] = &[0x55, 0x1D, 0x0F];

fn scheme_of(oid: &[u8]) -> Scheme {
    match oid {
        OID_RSA_SHA256 => Scheme::Pkcs1(Hash::Sha256),
        OID_RSA_SHA384 => Scheme::Pkcs1(Hash::Sha384),
        OID_RSA_SHA512 => Scheme::Pkcs1(Hash::Sha512),
        OID_ECDSA_SHA256 => Scheme::Ecdsa(Hash::Sha256),
        OID_ECDSA_SHA384 => Scheme::Ecdsa(Hash::Sha384),
        OID_ECDSA_SHA512 => Scheme::Ecdsa(Hash::Sha512),
        _ => Scheme::Unsupported,
    }
}

/// Days since 1970-01-01 of a civil date.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// UTCTime or GeneralizedTime (always with seconds and Z) as a Unix time.
fn parse_time(tag: u8, text: &[u8]) -> Option<u64> {
    let digits = |s: &[u8]| s.iter().try_fold(0i64, |n, &c| c.is_ascii_digit().then(|| n * 10 + (c - b'0') as i64));
    let (year, rest) = match (tag, text.len()) {
        (0x17, 13) => {
            let yy = digits(&text[..2])?;
            (if yy < 50 { 2000 + yy } else { 1900 + yy }, &text[2..])
        }
        (0x18, 15) => (digits(&text[..4])?, &text[4..]),
        _ => return None,
    };
    if *rest.last()? != b'Z' {
        return None;
    }
    let (month, day, hour, minute, second) =
        (digits(&rest[0..2])?, digits(&rest[2..4])?, digits(&rest[4..6])?, digits(&rest[6..8])?, digits(&rest[8..10])?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    u64::try_from(days_from_civil(year, month, day) * 86400 + hour * 3600 + minute * 60 + second).ok()
}

/// The element at the start of `data` with its header, and the rest.
fn whole(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let (_, _, rest) = der::read(data)?;
    Some((&data[..data.len() - rest.len()], rest))
}

fn parse_key(spki: &[u8]) -> Option<Key<'_>> {
    let (spki, _) = der::expect(spki, 0x30)?;
    let (algorithm, rest) = der::expect(spki, 0x30)?;
    let (bits, _) = der::expect(rest, 0x03)?;
    let (&unused, bits) = bits.split_first()?;
    if unused != 0 {
        return None;
    }
    let (oid, parameters) = der::expect(algorithm, 0x06)?;
    Some(match oid {
        OID_RSA_ENCRYPTION => {
            let (sequence, _) = der::expect(bits, 0x30)?;
            let (modulus, rest) = der::unsigned(sequence)?;
            let (exponent, _) = der::unsigned(rest)?;
            Key::Rsa { modulus, exponent }
        }
        OID_EC_KEY => {
            let (curve_oid, _) = der::expect(parameters, 0x06)?;
            let curve = match curve_oid {
                OID_P256 => Curve::P256,
                OID_P384 => Curve::P384,
                _ => return Some(Key::Unsupported),
            };
            Key::Ec { curve, point: bits }
        }
        _ => Key::Unsupported,
    })
}

impl<'a> Certificate<'a> {
    pub fn parse(data: &'a [u8]) -> Option<Certificate<'a>> {
        let (certificate, rest) = der::expect(data, 0x30)?;
        if !rest.is_empty() {
            return None;
        }
        let (tbs, after) = whole(certificate)?;
        let (algorithm, after) = der::expect(after, 0x30)?;
        let (signature, _) = der::expect(after, 0x03)?;
        let signature = signature.strip_prefix(&[0])?;
        let scheme = scheme_of(der::expect(algorithm, 0x06)?.0);
        let (mut fields, _) = der::expect(tbs, 0x30)?;
        if let Some((_, rest)) = der::expect(fields, 0xA0) {
            fields = rest; // version
        }
        let (_, fields) = der::expect(fields, 0x02)?; // serial number
        let (_, fields) = der::expect(fields, 0x30)?; // signature algorithm again
        let (issuer, fields) = whole(fields)?;
        let (validity, fields) = der::expect(fields, 0x30)?;
        let (subject, fields) = whole(fields)?;
        let (spki, mut fields) = whole(fields)?;
        let (tag, text, rest) = der::read(validity)?;
        let not_before = parse_time(tag, text)?;
        let (tag, text, _) = der::read(rest)?;
        let not_after = parse_time(tag, text)?;
        let mut certificate = Certificate {
            tbs,
            scheme,
            signature,
            issuer,
            subject,
            key: parse_key(spki)?,
            not_before,
            not_after,
            names: Vec::new(),
            is_ca: false,
            path_length: None,
            key_usage: None,
            limits: limits::Limits::default(),
        };
        // optional unique ids, then the extensions
        while let Some((tag, content, rest)) = der::read(fields) {
            if tag == 0xA3 {
                certificate.extensions(content)?;
            }
            fields = rest;
        }
        Some(certificate)
    }

    fn extensions(&mut self, content: &'a [u8]) -> Option<()> {
        let (mut list, _) = der::expect(content, 0x30)?;
        while !list.is_empty() {
            let (extension, rest) = der::expect(list, 0x30)?;
            list = rest;
            let (oid, mut after) = der::expect(extension, 0x06)?;
            let mut critical = false;
            if let Some((flag, rest)) = der::expect(after, 0x01) {
                critical = flag.first().is_some_and(|&b| b != 0);
                after = rest;
            }
            let (value, _) = der::expect(after, 0x04)?;
            match oid {
                OID_SAN => {
                    let (mut names, _) = der::expect(value, 0x30)?;
                    while let Some((tag, name, rest)) = der::read(names) {
                        if tag == 0x82 {
                            self.names.push(name);
                        }
                        names = rest;
                    }
                }
                OID_BASIC => {
                    let (mut fields, _) = der::expect(value, 0x30)?;
                    if let Some((flag, rest)) = der::expect(fields, 0x01) {
                        self.is_ca = flag.first().is_some_and(|&b| b != 0);
                        fields = rest;
                    }
                    if let Some((length, _)) = der::unsigned(fields) {
                        self.path_length = Some(length.iter().fold(0u64, |n, &b| n << 8 | b as u64));
                    }
                }
                OID_KEY_USAGE => {
                    let (bits, _) = der::expect(value, 0x03)?;
                    self.key_usage = bits.get(1).copied();
                }
                _ => self.limits.extension(oid, value, critical)?,
            }
        }
        Some(())
    }

    fn valid_at(&self, now: u64) -> bool {
        self.not_before <= now && now <= self.not_after
    }

    /// Is `self` signed by the holder of `issuer`'s key?
    fn signed_by(&self, issuer: &Certificate) -> bool {
        match (self.scheme, issuer.key) {
            (Scheme::Pkcs1(hash), Key::Rsa { modulus, exponent }) => {
                rsa::verify_pkcs1(modulus, exponent, hash.prefix(), &hash.digest(self.tbs), self.signature)
            }
            (Scheme::Ecdsa(hash), Key::Ec { curve, point }) => {
                ecdsa::verify(curve, point, &hash.digest(self.tbs), self.signature)
            }
            _ => false,
        }
    }

    /// May this certificate sign other certificates?
    fn may_sign_certificates(&self) -> bool {
        self.is_ca && self.key_usage.is_none_or(|bits| bits & 0x04 != 0)
    }

    pub fn matches_host(&self, host: &str) -> bool {
        let host = host.as_bytes();
        self.names.iter().any(|name| {
            if let Some(suffix) = name.strip_prefix(b"*.") {
                // one whole label, and at least two labels after it
                let Some(dot) = host.iter().position(|&c| c == b'.') else { return false };
                dot > 0 && suffix.contains(&b'.') && host[dot + 1..].eq_ignore_ascii_case(suffix)
            } else {
                name.eq_ignore_ascii_case(host)
            }
        })
    }
}

/// Checks a chain as the server sent it (the certificate of the server first)
/// against trusted root certificates. `now` is a Unix time.
///
/// A certificate of the chain is trusted when it is one of the roots (the same
/// name and key, which also covers roots that were cross-signed by another
/// authority) or when it was issued by one; what follows it in the chain is
/// then not needed.
pub fn verify_chain(chain: &[&[u8]], host: &str, now: u64, roots: &[&[u8]]) -> Result<(), &'static str> {
    let certificates: Vec<Certificate> =
        chain.iter().map(|c| Certificate::parse(c)).collect::<Option<_>>().ok_or("damaged certificate")?;
    if certificates.is_empty() {
        return Err("no certificate");
    }
    if certificates.len() > 8 {
        return Err("certificate chain too long");
    }
    if !certificates[0].matches_host(host) {
        return Err("the certificate is not for this host");
    }
    if certificates.iter().any(|c| !c.valid_at(now)) {
        return Err("certificate expired or not yet valid");
    }
    let anchors: Vec<Certificate> =
        roots.iter().filter_map(|r| Certificate::parse(r)).filter(|a| a.valid_at(now)).collect();
    for (k, certificate) in certificates.iter().enumerate() {
        for anchor in &anchors {
            // the certificate is the trusted one itself, or was issued by it
            if certificate.subject == anchor.subject
                && certificate.key == anchor.key
                && certificate.key != Key::Unsupported
            {
                return limits::check(&certificates[..k], anchor, host);
            }
            if certificate.issuer == anchor.subject && anchor.may_sign_certificates() && certificate.signed_by(anchor) {
                return limits::check(&certificates[..=k], anchor, host);
            }
        }
        let Some(above) = certificates.get(k + 1) else { break };
        if certificate.issuer != above.subject {
            return Err("the chain is broken");
        }
        if !above.may_sign_certificates() {
            return Err("a certificate in the chain is not a CA");
        }
        if above.path_length.is_some_and(|limit| (k as u64) > limit) {
            return Err("path length exceeded");
        }
        if !certificate.signed_by(above) {
            return Err("bad signature in the chain");
        }
    }
    Err("the certificate is not signed by a trusted authority")
}

/// The common name inside a Name, for messages.
fn common_name(name: &[u8]) -> alloc::string::String {
    let oid = [0x06, 0x03, 0x55, 0x04, 0x03];
    let Some(at) = name.windows(5).position(|w| w == oid) else { return alloc::string::String::from("?") };
    match der::read(&name[at + 5..]) {
        Some((_, text, _)) => alloc::string::String::from_utf8_lossy(text).into_owned(),
        None => alloc::string::String::from("?"),
    }
}

/// One line about a certificate, for error messages: who issued it and what key and signature it has.
pub fn describe(data: &[u8]) -> alloc::string::String {
    let Some(c) = Certificate::parse(data) else { return alloc::string::String::from("(damaged)") };
    let key = match c.key {
        Key::Rsa { modulus, .. } => alloc::format!("RSA-{}", modulus.len() * 8),
        Key::Ec { curve, .. } => alloc::format!("{curve:?}"),
        Key::Unsupported => alloc::string::String::from("unsupported key"),
    };
    let scheme = match c.scheme {
        Scheme::Pkcs1(h) => alloc::format!("RSA/{h:?}"),
        Scheme::Ecdsa(h) => alloc::format!("ECDSA/{h:?}"),
        Scheme::Unsupported => alloc::string::String::from("unsupported signature"),
    };
    alloc::format!("{} (issued by {}, key {key}, signed with {scheme})", common_name(c.subject), common_name(c.issuer))
}
