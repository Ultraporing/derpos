//! UDP, DHCP client and message parsing.

use super::*;

impl Net {
    pub(super) fn udp_send(&mut self, to: Mac, destination: Ip, source_port: u16, port: u16, data: &[u8]) -> bool {
        let mut p = Vec::with_capacity(8 + data.len());
        p.extend_from_slice(&source_port.to_be_bytes());
        p.extend_from_slice(&port.to_be_bytes());
        p.extend_from_slice(&((8 + data.len()) as u16).to_be_bytes());
        p.extend_from_slice(&[0, 0]); // no checksum
        p.extend_from_slice(data);
        self.ipv4(to, destination, 17, &p)
    }

    /// The next datagram for `port`, waiting up to `ms`.
    pub(super) fn udp_wait(
        &mut self,
        port: u16,
        ms: u64,
        mut wanted: impl FnMut(&Ip, &[u8]) -> bool,
    ) -> Option<(Ip, Vec<u8>)> {
        let end = cpu::Deadline::after_ms(ms);
        loop {
            let seen = arrivals();
            self.poll();
            if let Some(at) = self.udp.iter().position(|d| d.0 == port && wanted(&d.1, &d.3)) {
                let datagram = self.udp.remove(at);
                return Some((datagram.1, datagram.3));
            }
            if end.expired() {
                return None;
            }
            pause(seen);
        }
    }

    /// Asks a DHCP server for an address. True if the answer was applied.
    pub(super) fn dhcp(&mut self) -> bool {
        let xid = u32::from_le_bytes(crate::rng::bytes::<4>()); // random: a forged offer must guess it
        let old = self.ip;
        self.ip = [0; 4];
        self.udp.clear();
        let mut success = false;
        for _ in 0..2 {
            let discover = dhcp_message(self.nic.mac(), xid, 1, None);
            self.udp_send(BROADCAST, [255; 4], 68, 67, &discover);
            let Some((_, offer)) = self.udp_wait(68, 1000, |_, d| dhcp_parse(d, xid).is_some_and(|o| o.kind == 2))
            else {
                continue;
            };
            let offer = dhcp_parse(&offer, xid).unwrap();
            let request = dhcp_message(self.nic.mac(), xid, 3, Some((offer.address, offer.server)));
            self.udp_send(BROADCAST, [255; 4], 68, 67, &request);
            let Some((_, ack)) = self.udp_wait(68, 1000, |_, d| dhcp_parse(d, xid).is_some_and(|o| o.kind == 5)) else {
                continue;
            };
            let lease = dhcp_parse(&ack, xid).unwrap();
            self.ip = lease.address;
            self.mask = lease.mask.unwrap_or([255, 255, 255, 0]);
            self.gateway = lease.router.unwrap_or(lease.server);
            self.dns = lease.dns.unwrap_or(self.gateway);
            self.arp.clear();
            self.dhcp = true;
            success = true;
            break;
        }
        if !success {
            self.ip = old;
        }
        // a link that comes up later is asked again
        self.retry = !success && !self.nic.link_up();
        success
    }

    pub(super) fn poll(&mut self) {
        // a flood that refills the ring while it is emptied must not keep this loop (and its caller) busy for ever:
        // what is left is read at the next call
        for _ in 0..256 {
            let Some(frame) = self.nic.receive() else { break };
            self.handle(&frame);
        }
        self.drive_sends();
    }

    /// Whose MAC address a packet for `ip` goes to: its own on the local network, else the gateway's.
    pub(super) fn next_hop(&self, ip: Ip) -> Ip {
        if (0..4).all(|i| ip[i] & self.mask[i] == self.ip[i] & self.mask[i]) { ip } else { self.gateway }
    }

    /// The MAC address for `ip` on the local network, asking if needed.
    pub(super) fn resolve(&mut self, ip: Ip) -> Option<Mac> {
        // every connection and request starts here
        self.reselect();
        let hop = self.next_hop(ip);
        for _ in 0..3 {
            if let Some(entry) = self.arp.iter().find(|e| e.0 == hop) {
                return Some(entry.1);
            }
            let mut seen = arrivals();
            self.arp_packet(1, [0; 6], hop, BROADCAST);
            // about 400 ms; an answer ends the wait at once
            let end = cpu::Deadline::after_ms(400);
            while !end.expired() {
                pause(seen);
                seen = arrivals();
                self.poll();
                if self.arp.iter().any(|e| e.0 == hop) {
                    break;
                }
            }
        }
        self.arp.iter().find(|e| e.0 == hop).map(|e| e.1)
    }
}

pub(super) struct Lease {
    kind: u8,
    address: Ip,
    server: Ip,
    mask: Option<Ip>,
    router: Option<Ip>,
    dns: Option<Ip>,
}

/// A DHCP message of kind 1 (discover) or 3 (request).
pub(super) fn dhcp_message(mac: Mac, xid: u32, kind: u8, request: Option<(Ip, Ip)>) -> Vec<u8> {
    let mut m = alloc::vec![0u8; 236];
    m[0] = 1; // request
    m[1] = 1; // Ethernet
    m[2] = 6;
    m[4..8].copy_from_slice(&xid.to_be_bytes());
    m[10] = 0x80; // answer by broadcast: we have no address yet
    m[28..34].copy_from_slice(&mac);
    m.extend_from_slice(&[99, 130, 83, 99]); // magic cookie
    m.extend_from_slice(&[53, 1, kind]);
    if let Some((address, server)) = request {
        m.extend_from_slice(&[50, 4]);
        m.extend_from_slice(&address);
        m.extend_from_slice(&[54, 4]);
        m.extend_from_slice(&server);
    }
    m.extend_from_slice(&[55, 3, 1, 3, 6, 255]); // want: mask, router, DNS
    m.resize(300, 0);
    m
}

pub(super) fn dhcp_parse(m: &[u8], xid: u32) -> Option<Lease> {
    if m.len() < 241 || m[0] != 2 || m[4..8] != xid.to_be_bytes() || m[236..240] != [99, 130, 83, 99] {
        return None;
    }
    let mut lease = Lease {
        kind: 0,
        address: m[16..20].try_into().ok()?,
        server: m[20..24].try_into().ok()?,
        mask: None,
        router: None,
        dns: None,
    };
    let mut at = 240;
    while at + 1 < m.len() && m[at] != 255 {
        if m[at] == 0 {
            at += 1;
            continue;
        }
        let (code, length) = (m[at], m[at + 1] as usize);
        let value = m.get(at + 2..at + 2 + length)?;
        let first = value.get(..4).and_then(|v| <Ip>::try_from(v).ok());
        match code {
            53 => lease.kind = *value.first()?,
            54 => lease.server = first?,
            1 => lease.mask = first,
            3 => lease.router = first,
            6 => lease.dns = first,
            _ => {}
        }
        at += 2 + length;
    }
    (lease.kind != 0).then_some(lease)
}

/// Skips a name in a DNS message; returns the position behind it.
pub(super) fn skip_name(m: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let length = *m.get(at)? as usize;
        if length & 0xC0 == 0xC0 {
            return Some(at + 2);
        }
        if length == 0 {
            return Some(at + 1);
        }
        at += length + 1;
    }
}
