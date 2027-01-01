//! Ethernet, ARP, IPv4, ICMP and TCP segment handling.

use super::*;

pub(super) fn checksum(data: &[u8]) -> u16 {
    let mut sum = 0u32;
    for pair in data.chunks(2) {
        sum += u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)]) as u32;
    }
    while sum > 0xFFFF {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

impl Net {
    pub(super) fn ethernet(&mut self, to: Mac, kind: u16, payload: &[u8]) -> bool {
        let mut frame = Vec::with_capacity(14 + payload.len());
        frame.extend_from_slice(&to);
        frame.extend_from_slice(&self.nic.mac());
        frame.extend_from_slice(&kind.to_be_bytes());
        frame.extend_from_slice(payload);
        self.nic.send(&frame)
    }

    pub(super) fn arp_packet(&mut self, operation: u16, target_mac: Mac, target_ip: Ip, to: Mac) -> bool {
        let mut p = Vec::with_capacity(28);
        p.extend_from_slice(&[0, 1, 8, 0, 6, 4]);
        p.extend_from_slice(&operation.to_be_bytes());
        p.extend_from_slice(&self.nic.mac());
        p.extend_from_slice(&self.ip);
        p.extend_from_slice(&target_mac);
        p.extend_from_slice(&target_ip);
        self.ethernet(to, 0x0806, &p)
    }

    pub(super) fn ipv4(&mut self, to: Mac, destination: Ip, protocol: u8, payload: &[u8]) -> bool {
        let mut p = alloc::vec![0x45, 0, 0, 0, 0, 0, 0x40, 0, 64, protocol, 0, 0];
        p[2..4].copy_from_slice(&((20 + payload.len()) as u16).to_be_bytes());
        p.extend_from_slice(&self.ip);
        p.extend_from_slice(&destination);
        let sum = checksum(&p);
        p[10..12].copy_from_slice(&sum.to_be_bytes());
        p.extend_from_slice(payload);
        self.ethernet(to, 0x0800, &p)
    }

    pub(super) fn handle(&mut self, frame: &[u8]) {
        if frame.len() < 14 {
            return;
        }
        let body = &frame[14..];
        match u16::from_be_bytes([frame[12], frame[13]]) {
            0x0806 if body.len() >= 28 => {
                let (operation, sender_mac, sender_ip, target_ip) =
                    (u16::from_be_bytes([body[6], body[7]]), &body[8..14], &body[14..18], &body[24..28]);
                let (sender_mac, sender_ip): (Mac, Ip) =
                    (sender_mac.try_into().unwrap(), sender_ip.try_into().unwrap());
                if sender_ip != [0; 4] {
                    if let Some(entry) = self.arp.iter_mut().find(|e| e.0 == sender_ip) {
                        entry.1 = sender_mac;
                    } else {
                        // a flood of made-up senders pushes the oldest entry out instead of closing the table (the
                        // gateway's entry is looked up again by a request when it is gone)
                        if self.arp.len() >= 64 {
                            self.arp.remove(0);
                        }
                        self.arp.push((sender_ip, sender_mac));
                    }
                }
                if operation == 1 && target_ip == self.ip {
                    self.arp_packet(2, sender_mac, sender_ip, sender_mac);
                }
            }
            0x0800 if body.len() >= 20 && body[0] >> 4 == 4 => {
                let header = (body[0] & 15) as usize * 4;
                let total = u16::from_be_bytes([body[2], body[3]]) as usize;
                if header < 20 || total > body.len() || total < header || checksum(&body[..header]) != 0 {
                    return;
                }
                // fragments are not put together: a piece must not be read as a whole datagram
                if u16::from_be_bytes([body[6], body[7]]) & 0x3FFF != 0 {
                    return;
                }
                let (source, destination): (Ip, Ip) =
                    (body[12..16].try_into().unwrap(), body[16..20].try_into().unwrap());
                // loopback addresses never come from a card (RFC 1122): a datagram must not pass as one of this machine
                if source[0] == 127 || destination[0] == 127 {
                    return;
                }
                if self.ip != [0; 4] && destination != self.ip && destination != [255; 4] {
                    return;
                }
                // from one other machine to this one: never to or from everybody or a group
                let peer =
                    destination == self.ip && source != self.ip && !matches!(source[0], 0 | 224..) && frame[6] & 1 == 0;
                if super::guest::take(&body[..total], peer, |port, from| self.uses(port, (source, from))) {
                    return;
                }
                let payload = &body[header..total];
                if body[9] == 6 {
                    let mac = frame[6..12].try_into().unwrap();
                    self.tcp_input(source, mac, destination == self.ip, payload);
                    return;
                }
                if body[9] == 17 && payload.len() >= 8 {
                    if self.udp.len() >= 16 {
                        self.udp.remove(0); // flooded: the oldest goes, so answers we wait for still arrive
                    }
                    let length = (u16::from_be_bytes([payload[4], payload[5]]) as usize).clamp(8, payload.len());
                    let port = u16::from_be_bytes([payload[2], payload[3]]);
                    super::userland::udp_arrived(port);
                    self.udp.push((
                        port,
                        source,
                        u16::from_be_bytes([payload[0], payload[1]]),
                        payload[8..length].to_vec(),
                    ));
                    return;
                }
                if body[9] == 1 && payload.len() >= 8 && checksum(payload) == 0 {
                    if payload[0] == 0 && super::echo::echo_arrived(&mut self.pings, &body[..total], header) {
                        return;
                    }
                    match payload[0] {
                        8 => {
                            // echo request: answer with the same data
                            let mut reply = payload.to_vec();
                            reply[0] = 0;
                            reply[2..4].fill(0);
                            let sum = checksum(&reply);
                            reply[2..4].copy_from_slice(&sum.to_be_bytes());
                            if let Some(mac) = self.arp.iter().find(|e| e.0 == source).map(|e| e.1) {
                                self.ipv4(mac, source, 1, &reply);
                            }
                        }
                        0 if self.replies.len() < 16 => {
                            self.replies.push((
                                u16::from_be_bytes([payload[4], payload[5]]),
                                u16::from_be_bytes([payload[6], payload[7]]),
                                source,
                            ));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn tcp_segment(&mut self, at: usize, flags: u8, data: &[u8], options: &[u8]) -> bool {
        let Some(c) = self.conns.get(at) else { return false };
        let ports = (c.local_port, c.remote_port);
        self.segment(c.mac, c.remote, ports, (c.seq, c.ack), flags, data, options)
    }

    /// One segment: `ports` are ours and the peer's, `numbers` the sequence and acknowledgement numbers.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn segment(
        &mut self,
        mac: Mac,
        remote: Ip,
        ports: (u16, u16),
        numbers: (u32, u32),
        flags: u8,
        data: &[u8],
        options: &[u8],
    ) -> bool {
        let mut p = Vec::with_capacity(20 + options.len() + data.len());
        p.extend_from_slice(&ports.0.to_be_bytes());
        p.extend_from_slice(&ports.1.to_be_bytes());
        p.extend_from_slice(&numbers.0.to_be_bytes());
        p.extend_from_slice(&(if flags & 0x10 != 0 { numbers.1 } else { 0 }).to_be_bytes());
        p.push(((20 + options.len()) as u8 / 4) << 4);
        p.push(flags);
        p.extend_from_slice(&(super::reasm::WINDOW as u16).to_be_bytes()); // window
        p.extend_from_slice(&[0, 0, 0, 0]);
        p.extend_from_slice(options);
        p.extend_from_slice(data);
        let sum = tcp_checksum(self.ip, remote, &p);
        p[16..18].copy_from_slice(&sum.to_be_bytes());
        self.ipv4(mac, remote, 6, &p)
    }

    /// `ours` says that the segment was sent to this machine's address (not to everybody).
    pub(super) fn tcp_input(&mut self, source: Ip, mac: Mac, ours: bool, segment: &[u8]) {
        let local = self.ip;
        if segment.len() < 20 || tcp_checksum(source, local, segment) != 0 {
            return;
        }
        let (sport, dport) =
            (u16::from_be_bytes([segment[0], segment[1]]), u16::from_be_bytes([segment[2], segment[3]]));
        let (seq, ack) = (
            u32::from_be_bytes(segment[4..8].try_into().unwrap()),
            u32::from_be_bytes(segment[8..12].try_into().unwrap()),
        );
        let (offset, flags) = ((segment[12] >> 4) as usize * 4, segment[13]);
        if offset < 20 || offset > segment.len() {
            return;
        }
        let data = &segment[offset..];
        let belongs = |c: &Conn| c.remote == source && c.remote_port == sport && c.local_port == dport;
        let at = match self.conns.iter().position(belongs) {
            Some(at) => at,
            None => {
                let window = u32::from(u16::from_be_bytes([segment[14], segment[15]]));
                let mss = mss_option(&segment[20..offset]);
                let head = Segment { sport, dport, seq, ack, flags, window, mss };
                if !ours || !self.listen_input(source, mac, &head) {
                    return;
                }
                self.conns.len() - 1 // the connection this segment completed
            }
        };
        let c = &mut self.conns[at];
        if flags & 4 != 0 {
            match reset_action(c.state, flags, seq, ack, c.seq, c.ack) {
                Reset::Close => c.state = 0,
                Reset::Challenge => {
                    self.tcp_segment(at, 0x10, &[], &[]);
                }
                Reset::Ignore => {}
            }
            return;
        }
        let window = u32::from(u16::from_be_bytes([segment[14], segment[15]]));
        match c.state {
            1 if flags & 0x12 == 0x12 && ack == c.seq.wrapping_add(1) => {
                c.window = window;
                c.mss = mss_option(&segment[20..offset]).unwrap_or(536);
                c.ack = seq.wrapping_add(1);
                c.seq = ack; // the SYN used one number
                c.una = ack;
                c.state = 2;
                self.tcp_segment(at, 0x10, &[], &[]);
            }
            // a segment of an open connection without ACK is not valid (RFC 9293), nor one that acknowledges
            // something never sent or long gone: no data and no window from it
            2 if flags & 0x10 == 0 || !ack_acceptable(ack, c.una, c.seq) => {}
            2 => {
                c.window = window;
                // an acknowledgement moves forward, and never past what was sent
                c.acknowledged(ack, window);
                let mut reply = false;
                if !data.is_empty() {
                    // in order, or kept until the gap before it is filled; acknowledged either way (a duplicate
                    // acknowledgement tells the sender about the gap)
                    c.take_in(seq, data);
                    reply = true;
                }
                if flags & 1 != 0 && seq.wrapping_add(data.len() as u32) == c.ack {
                    c.ack = c.ack.wrapping_add(1);
                    c.fin = true;
                    reply = true;
                }
                if reply {
                    self.tcp_segment(at, 0x10, &[], &[]);
                }
            }
            _ => {}
        }
    }
}

/// The fields of a segment's header that a listening port looks at.
pub(super) struct Segment {
    pub(super) sport: u16,
    pub(super) dport: u16,
    pub(super) seq: u32,
    pub(super) ack: u32,
    pub(super) flags: u8,
    pub(super) window: u32,
    pub(super) mss: Option<usize>,
}

#[derive(PartialEq)]
enum Reset {
    Close,
    /// somewhere in the window: answer with what is expected, so a real peer sends an exact reset (RFC 5961)
    Challenge,
    Ignore,
}

/// What a segment with RST does. Only one that hits the expected number exactly (or, before the connection is up,
/// acknowledges our SYN) ends the connection: a blind sender has to guess all 32 bits, not just the window.
fn reset_action(state: u8, flags: u8, seq: u32, ack: u32, our_seq: u32, expected: u32) -> Reset {
    match state {
        1 if flags & 0x10 != 0 && ack == our_seq.wrapping_add(1) => Reset::Close,
        2 if seq == expected => Reset::Close,
        2 if seq.wrapping_sub(expected) < super::reasm::WINDOW => Reset::Challenge,
        _ => Reset::Ignore,
    }
}

/// Whether the acknowledgement of a segment fits the connection (RFC 5961 section 5): somebody who cannot see the
/// traffic has to guess it, too, not only a sequence number in the window. Behind `una` as far as the largest window
/// without scaling; past `next` as far as may be in flight, as `next` steps back while data is sent again.
fn ack_acceptable(ack: u32, una: u32, next: u32) -> bool {
    let low = una.wrapping_sub(0xFFFF);
    ack.wrapping_sub(low) <= next.wrapping_sub(low).wrapping_add(super::tcp::MAX_IN_FLIGHT as u32)
}

/// The maximum segment size option of a SYN (kind 2, length 4), kept between 64 and 1460 bytes.
fn mss_option(mut options: &[u8]) -> Option<usize> {
    while let [kind, rest @ ..] = options {
        match kind {
            0 => return None,
            1 => options = rest,
            _ => {
                let length = *rest.first()? as usize;
                if length < 2 || length > options.len() {
                    return None;
                }
                if *kind == 2 && length == 4 {
                    return Some((u16::from_be_bytes([options[2], options[3]]) as usize).clamp(64, 1460));
                }
                options = &options[length..];
            }
        }
    }
    None
}

/// For `selftest`: receive reassembly, which resets and acknowledgements count, and the MSS option parser on good,
/// padded, clamped and broken option lists.
pub(crate) fn selftest() -> bool {
    super::reasm::selftest()
        && super::send::selftest()
        && ack_acceptable(1000, 1000, 1000)
        && ack_acceptable(1000u32.wrapping_sub(0xFFFF), 1000, 1000)
        && !ack_acceptable(1000u32.wrapping_sub(0x10000), 1000, 1000)
        && ack_acceptable(1000 + 16 * 1024, 1000, 1000)
        && !ack_acceptable(1000 + 16 * 1024 + 1, 1000, 1000)
        && ack_acceptable(5, u32::MAX - 5, 10)
        && !ack_acceptable(0x8000_0000, 1000, 2000)
        && reset_action(1, 0x14, 0, 8, 7, 0) == Reset::Close
        && reset_action(1, 0x04, 0, 8, 7, 0) == Reset::Ignore
        && reset_action(1, 0x14, 0, 9, 7, 0) == Reset::Ignore
        && reset_action(2, 0x04, 500, 0, 0, 500) == Reset::Close
        && reset_action(2, 0x04, 501, 0, 0, 500) == Reset::Challenge
        && reset_action(2, 0x04, 499, 0, 0, 500) == Reset::Ignore
        && reset_action(2, 0x04, 4, 0, 0, u32::MAX - 3) == Reset::Challenge
        && mss_option(&[2, 4, 0x05, 0xB4]) == Some(1460)
        && mss_option(&[1, 1, 2, 4, 0x02, 0x18]) == Some(536)
        && mss_option(&[2, 4, 0, 10]) == Some(64)
        && mss_option(&[2, 4, 0xFF, 0xFF]) == Some(1460)
        && mss_option(&[4, 2, 2, 4, 1, 0]) == Some(256)
        && mss_option(&[2, 4, 5]).is_none()
        && mss_option(&[3, 0, 2, 4, 1, 0]).is_none()
        && mss_option(&[3, 9, 2, 4, 1, 0]).is_none()
        && mss_option(&[0, 2, 4, 1, 0]).is_none()
        && mss_option(&[]).is_none()
}

/// The TCP checksum, with the pseudo header. Zero for a good segment.
pub(super) fn tcp_checksum(source: Ip, destination: Ip, segment: &[u8]) -> u16 {
    let mut p = Vec::with_capacity(12 + segment.len());
    p.extend_from_slice(&source);
    p.extend_from_slice(&destination);
    p.extend_from_slice(&[0, 6]);
    p.extend_from_slice(&(segment.len() as u16).to_be_bytes());
    p.extend_from_slice(segment);
    checksum(&p)
}
