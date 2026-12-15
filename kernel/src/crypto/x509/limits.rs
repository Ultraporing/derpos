//! What a certificate is restricted to: the names an authority may vouch for, the uses of its key, and critical
//! extensions nobody here understands (RFC 5280: then the certificate must not be used).

use super::{Certificate, der};
use alloc::vec::Vec;

const OID_EXTENDED_KEY_USAGE: &[u8] = &[0x55, 0x1D, 0x25];
const OID_ANY_USAGE: &[u8] = &[0x55, 0x1D, 0x25, 0x00];
const OID_SERVER_AUTH: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
const OID_NAME_CONSTRAINTS: &[u8] = &[0x55, 0x1D, 0x1E];
/// May be marked critical and change nothing for a server check: policies and their constraints and mappings, inhibit
/// any policy, CRL distribution points and the key identifiers.
const HARMLESS: [&[u8]; 7] = [
    &[0x55, 0x1D, 0x20],
    &[0x55, 0x1D, 0x21],
    &[0x55, 0x1D, 0x24],
    &[0x55, 0x1D, 0x36],
    &[0x55, 0x1D, 0x1F],
    &[0x55, 0x1D, 0x23],
    &[0x55, 0x1D, 0x0E],
];

#[derive(Default)]
pub(super) struct Limits<'a> {
    unknown_critical: bool,
    /// An extended key usage is there and does not allow TLS servers.
    not_for_servers: bool,
    permitted: Vec<&'a [u8]>,
    excluded: Vec<&'a [u8]>,
}

impl<'a> Limits<'a> {
    /// An extension that the parser of the certificate does not handle itself.
    pub(super) fn extension(&mut self, oid: &[u8], value: &'a [u8], critical: bool) -> Option<()> {
        if oid == OID_EXTENDED_KEY_USAGE {
            let (mut usages, _) = der::expect(value, 0x30)?;
            let mut servers = false;
            while !usages.is_empty() {
                let (usage, rest) = der::expect(usages, 0x06)?;
                servers |= usage == OID_SERVER_AUTH || usage == OID_ANY_USAGE;
                usages = rest;
            }
            self.not_for_servers = !servers;
        } else if oid == OID_NAME_CONSTRAINTS {
            let (mut fields, _) = der::expect(value, 0x30)?;
            while let Some((tag, subtrees, rest)) = der::read(fields) {
                let list = match tag {
                    0xA0 => &mut self.permitted,
                    0xA1 => &mut self.excluded,
                    _ => return None,
                };
                let mut subtrees = subtrees;
                while !subtrees.is_empty() {
                    let (subtree, rest) = der::expect(subtrees, 0x30)?;
                    subtrees = rest;
                    // only constraints of host names (dNSName) say something about a TLS server
                    let (tag, name, _) = der::read(subtree)?;
                    if tag == 0x82 {
                        list.push(name);
                    }
                }
                fields = rest;
            }
        } else if critical && !HARMLESS.contains(&oid) {
            self.unknown_critical = true;
        }
        Some(())
    }
}

/// Whether `name` is the domain `base` or lies below it (`.example.com` as base: only below).
fn within(name: &[u8], base: &[u8]) -> bool {
    if base.is_empty() {
        return true;
    }
    let Some(start) = name.len().checked_sub(base.len()) else { return false };
    name[start..].eq_ignore_ascii_case(base) && (start == 0 || base[0] == b'.' || name[start - 1] == b'.')
}

/// Applies the restrictions of the path: `chain` from the server's certificate up to the one below `anchor`.
pub(super) fn check(chain: &[Certificate], anchor: &Certificate, host: &str) -> Result<(), &'static str> {
    if chain.iter().any(|c| c.limits.unknown_critical) {
        return Err("a certificate has a critical extension that is not understood");
    }
    if chain.iter().any(|c| c.limits.not_for_servers) {
        return Err("a certificate in the chain is not meant for servers");
    }
    let Some(server) = chain.first() else { return Ok(()) };
    let names = || server.names.iter().copied().chain([host.as_bytes()]);
    for authority in chain.iter().skip(1).chain([anchor]) {
        let limits = &authority.limits;
        let outside =
            !limits.permitted.is_empty() && names().any(|name| !limits.permitted.iter().any(|base| within(name, base)));
        if outside || names().any(|name| limits.excluded.iter().any(|base| within(name, base))) {
            return Err("an authority in the chain may not vouch for this name");
        }
    }
    Ok(())
}
