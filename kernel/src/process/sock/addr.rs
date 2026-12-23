//! Addresses of internet sockets. Inside the kernel all are IPv6 addresses, an IPv4 one in its mapped form
//! (::ffff:a.b.c.d), so that one set of rules covers both families. The only IPv6 there is beyond that is loopback.

use super::*;

pub(in super::super) const AF_INET6: u64 = 10;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Addr {
    pub(super) ip: [u8; 16],
    pub(super) port: u16,
}

impl Addr {
    pub(super) fn v4_of(ip: [u8; 4], port: u16) -> Addr {
        let mut all = [0u8; 16];
        all[10] = 0xFF;
        all[11] = 0xFF;
        all[12..].copy_from_slice(&ip);
        Addr { ip: all, port }
    }

    /// The loopback address of a family.
    pub(super) fn loopback(v4: bool, port: u16) -> Addr {
        if v4 {
            return Addr::v4_of([127, 0, 0, 1], port);
        }
        let mut ip = [0u8; 16];
        ip[15] = 1;
        Addr { ip, port }
    }

    pub(super) fn v4(&self) -> Option<[u8; 4]> {
        (self.ip[..10] == [0; 10] && self.ip[10..12] == [0xFF; 2])
            .then(|| [self.ip[12], self.ip[13], self.ip[14], self.ip[15]])
    }

    /// `::` or 0.0.0.0.
    pub(super) fn is_any(&self) -> bool {
        self.ip == [0; 16] || self.v4() == Some([0; 4])
    }

    /// `::1` or 127.0.0.0/8.
    pub(super) fn is_loopback(&self) -> bool {
        self.ip == Addr::loopback(false, 0).ip || self.v4().is_some_and(|ip| ip[0] == 127)
    }

    /// `struct sockaddr_in`, or `struct sockaddr_in6` for a socket of that family.
    pub(super) fn raw(&self, v6: bool) -> Vec<u8> {
        let mut raw = alloc::vec![0u8; if v6 { 28 } else { 16 }];
        raw[2..4].copy_from_slice(&self.port.to_be_bytes());
        if v6 {
            raw[0] = AF_INET6 as u8;
            raw[8..24].copy_from_slice(&self.ip);
        } else {
            raw[0] = AF_INET as u8;
            raw[4..8].copy_from_slice(&self.v4().unwrap_or_default());
        }
        raw
    }

    /// What a program passed for a socket of the family.
    pub(super) fn parse(raw: &[u8], v6: bool) -> Result<Addr, i64> {
        let (family, shortest) = if v6 { (AF_INET6, 24) } else { (AF_INET, 8) };
        if raw.len() < shortest {
            return Err(EINVAL);
        }
        if raw[..2] != (family as u16).to_le_bytes() {
            return Err(EAFNOSUPPORT);
        }
        let port = u16::from_be_bytes([raw[2], raw[3]]);
        if !v6 {
            return Ok(Addr::v4_of([raw[4], raw[5], raw[6], raw[7]], port));
        }
        let mut ip = [0u8; 16];
        ip.copy_from_slice(&raw[8..24]);
        Ok(Addr { ip, port })
    }
}

/// The two ends of a loopback TCP connection, carried by the pipe end that stands for it.
#[derive(Clone, Copy)]
pub(in super::super) struct Names {
    pub(super) v6: bool,
    pub(super) local: Addr,
    pub(super) peer: Addr,
}
