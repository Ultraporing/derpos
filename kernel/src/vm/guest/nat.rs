//! The network of a guest (`guest -n`): the guest sits alone on a made-up network with this as its router. It answers
//! ARP, DHCP and pings itself and translates the guest's TCP, UDP and echo requests to the host's address, on ports of
//! a range of their own. Nothing from outside reaches the guest but the answers to what it sent. Every packet of the
//! guest is hostile. Uses nothing of the kernel, so `derptool` tests it.

extern crate alloc;

use alloc::vec::Vec;

pub type Ip = [u8; 4];
pub const GUEST_MAC: [u8; 6] = [0x52, 0x54, 0, 0x44, 0x4F, 0x53];
const ROUTER_MAC: [u8; 6] = [0x52, 0x54, 0, 0x44, 0x4F, 1];
pub const GUEST_IP: Ip = [192, 168, 77, 2];
const ROUTER_IP: Ip = [192, 168, 77, 1];
/// The host's ports (and echo identifiers) that belong to the guest.
pub const PORTS: core::ops::Range<u16> = 40000..40256;
/// The largest IP packet.
const MTU: usize = 1500;
const ICMP: u8 = 1;
const TCP: u8 = 6;
const UDP: u8 = 17;

/// What to do with a frame of the guest.
pub enum Out {
    Nothing,
    /// A frame back to the guest.
    Reply(Vec<u8>),
    /// An IPv4 packet from the host's address into the world.
    Send(Vec<u8>),
}

#[derive(Clone, Copy, PartialEq)]
struct Flow {
    protocol: u8,
    guest_port: u16,
    remote: Ip,
    remote_port: u16,
}

#[derive(Default)]
pub struct Nat {
    /// The flow of port `PORTS.start + i`.
    flows: Vec<Flow>,
    /// The port that is taken over next when all are in use.
    next: usize,
}

fn be16(data: &[u8], at: usize) -> u16 {
    data.get(at..at + 2).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]))
}

fn sum(parts: &[&[u8]]) -> u16 {
    let mut total = 0u32;
    for part in parts {
        for pair in part.chunks(2) {
            total += u32::from(u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)]));
        }
    }
    while total > 0xFFFF {
        total = (total & 0xFFFF) + (total >> 16);
    }
    !(total as u16)
}

/// The checksum of a TCP or UDP segment; 0 for one that is right.
fn segment_sum(source: Ip, destination: Ip, protocol: u8, segment: &[u8]) -> u16 {
    let length = (segment.len() as u16).to_be_bytes();
    sum(&[&source, &destination, &[0, protocol], &length, segment])
}

/// Where the checksum of the protocol lies, and the shortest segment.
fn layout(protocol: u8) -> Option<(usize, usize)> {
    match protocol {
        ICMP => Some((2, 8)),
        TCP => Some((16, 20)),
        UDP => Some((6, 8)),
        _ => None,
    }
}

/// An IPv4 packet with a plain header around `segment`, whose checksum is made here.
fn packet(source: Ip, destination: Ip, protocol: u8, mut segment: Vec<u8>) -> Vec<u8> {
    if let Some((at, _)) = layout(protocol).filter(|&(_, shortest)| segment.len() >= shortest) {
        segment[at..at + 2].fill(0);
        let check = match protocol {
            ICMP => sum(&[&segment]),
            _ => segment_sum(source, destination, protocol, &segment),
        };
        // a UDP checksum of 0 would say there is none
        let check = if protocol == UDP && check == 0 { 0xFFFF } else { check };
        segment[at..at + 2].copy_from_slice(&check.to_be_bytes());
    }
    let mut p = alloc::vec![0x45, 0, 0, 0, 0, 0, 0x40, 0, 64, protocol, 0, 0];
    p[2..4].copy_from_slice(&((20 + segment.len()) as u16).to_be_bytes());
    p.extend_from_slice(&source);
    p.extend_from_slice(&destination);
    let check = sum(&[&p]);
    p[10..12].copy_from_slice(&check.to_be_bytes());
    p.extend_from_slice(&segment);
    p
}

fn frame(kind: u16, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(14 + payload.len());
    f.extend_from_slice(&GUEST_MAC);
    f.extend_from_slice(&ROUTER_MAC);
    f.extend_from_slice(&kind.to_be_bytes());
    f.extend_from_slice(payload);
    f
}

/// The protocol, addresses and segment of a whole IPv4 packet; fragments are not put together.
fn parse(body: &[u8]) -> Option<(u8, Ip, Ip, &[u8])> {
    let header = usize::from(body.first()? & 15) * 4;
    let total = usize::from(be16(body, 2));
    if body[0] >> 4 != 4 || header < 20 || total < header || total > body.len() || total > MTU {
        return None;
    }
    if be16(body, 6) & 0x3FFF != 0 {
        return None;
    }
    let source: Ip = body.get(12..16)?.try_into().ok()?;
    let destination: Ip = body.get(16..20)?.try_into().ok()?;
    let segment = &body[header..total];
    let (_, shortest) = layout(body[9])?;
    (segment.len() >= shortest).then_some((body[9], source, destination, segment))
}

/// Addresses the guest may not send to: this host and this link, multicast and broadcast.
fn barred(to: Ip, host: Ip) -> bool {
    to == host || matches!(to[0], 0 | 127 | 224..) || to[..2] == [169, 254] || to[..3] == ROUTER_IP[..3]
}

impl Nat {
    /// The host's port for a flow of the guest.
    fn port(&mut self, flow: Flow) -> u16 {
        let at = match self.flows.iter().position(|f| *f == flow) {
            Some(at) => at,
            None if self.flows.len() < PORTS.len() => {
                self.flows.push(flow);
                self.flows.len() - 1
            }
            None => {
                let at = self.next;
                self.next = (at + 1) % PORTS.len();
                self.flows[at] = flow;
                at
            }
        };
        PORTS.start + at as u16
    }

    /// A frame the guest sent. `host` and `dns` are the host's address and name server.
    pub fn outbound(&mut self, data: &[u8], host: Ip, dns: Ip) -> Out {
        let Some(body) = data.get(14..) else { return Out::Nothing };
        match be16(data, 12) {
            0x0806 => return arp(body),
            0x0800 => {}
            _ => return Out::Nothing,
        }
        let Some((protocol, source, to, segment)) = parse(body) else { return Out::Nothing };
        if protocol == UDP && be16(segment, 2) == 67 {
            return dhcp(&segment[8..], dns);
        }
        if source != GUEST_IP {
            return Out::Nothing;
        }
        if to == ROUTER_IP {
            if protocol == ICMP && segment[0] == 8 {
                let mut echo = segment.to_vec();
                echo[0] = 0;
                return Out::Reply(frame(0x0800, &packet(ROUTER_IP, GUEST_IP, ICMP, echo)));
            }
            return Out::Nothing;
        }
        if barred(to, host) {
            return Out::Nothing;
        }
        let mut segment = segment.to_vec();
        // where the guest's port (or echo identifier) is
        let at = if protocol == ICMP { 4 } else { 0 };
        if protocol == ICMP && segment[0] != 8 {
            return Out::Nothing;
        }
        let remote_port = if protocol == ICMP { 0 } else { be16(&segment, 2) };
        let port = self.port(Flow { protocol, guest_port: be16(&segment, at), remote: to, remote_port });
        segment[at..at + 2].copy_from_slice(&port.to_be_bytes());
        Out::Send(packet(host, to, protocol, segment))
    }

    /// An IPv4 packet that came for one of the guest's ports: the frame for the guest, if it answers a flow of it.
    pub fn inbound(&mut self, body: &[u8]) -> Option<Vec<u8>> {
        let (protocol, source, to, segment) = parse(body)?;
        let good = match protocol {
            ICMP => sum(&[segment]) == 0,
            UDP if be16(segment, 6) == 0 => true,
            _ => segment_sum(source, to, protocol, segment) == 0,
        };
        if !good || protocol == ICMP && segment[0] != 0 {
            return None;
        }
        let (at, remote_port) = if protocol == ICMP { (4, 0) } else { (2, be16(segment, 0)) };
        let port = be16(segment, at);
        let flow = self.flows.get(usize::from(port.checked_sub(PORTS.start)?))?;
        if (flow.protocol, flow.remote, flow.remote_port) != (protocol, source, remote_port) {
            return None;
        }
        let mut segment = segment.to_vec();
        segment[at..at + 2].copy_from_slice(&flow.guest_port.to_be_bytes());
        Some(frame(0x0800, &packet(source, GUEST_IP, protocol, segment)))
    }
}

/// Every address of the made-up network but the guest's own is the router.
fn arp(body: &[u8]) -> Out {
    if body.len() < 28 || body[..8] != [0, 1, 8, 0, 6, 4, 0, 1] || body[24..28] == GUEST_IP {
        return Out::Nothing;
    }
    let mut p = alloc::vec![0, 1, 8, 0, 6, 4, 0, 2];
    p.extend_from_slice(&ROUTER_MAC);
    p.extend_from_slice(&body[24..28]);
    p.extend_from_slice(&body[8..18]);
    Out::Reply(frame(0x0806, &p))
}

/// Offers and confirms the one address.
fn dhcp(message: &[u8], dns: Ip) -> Out {
    if message.len() < 240 || message[0] != 1 || message[236..240] != [99, 130, 83, 99] {
        return Out::Nothing;
    }
    let mut options = &message[240..];
    let mut kind = 0;
    while let [code, rest @ ..] = options {
        match *code {
            0 => options = rest,
            255 => break,
            _ => {
                let Some((&length, rest)) = rest.split_first() else { break };
                let Some(value) = rest.get(..usize::from(length)) else { break };
                if *code == 53 && length == 1 {
                    kind = value[0];
                }
                options = &rest[value.len()..];
            }
        }
    }
    let answer = match kind {
        1 => 2, // discover: offer
        3 => 5, // request: acknowledge
        _ => return Out::Nothing,
    };
    let mut reply = alloc::vec![0u8; 240];
    reply[..4].copy_from_slice(&[2, 1, 6, 0]);
    reply[4..8].copy_from_slice(&message[4..8]); // transaction
    reply[10..12].copy_from_slice(&message[10..12]); // flags
    reply[16..20].copy_from_slice(&GUEST_IP);
    reply[20..24].copy_from_slice(&ROUTER_IP);
    reply[28..44].copy_from_slice(&message[28..44]); // hardware address
    reply[236..240].copy_from_slice(&[99, 130, 83, 99]);
    reply.extend_from_slice(&[53, 1, answer, 51, 4, 0, 1, 0x51, 0x80, 1, 4, 255, 255, 255, 0]);
    for (code, address) in [(54, ROUTER_IP), (3, ROUTER_IP), (6, dns)] {
        reply.extend_from_slice(&[code, 4]);
        reply.extend_from_slice(&address);
    }
    reply.push(255);
    let mut udp = alloc::vec![0, 67, 0, 68, 0, 0, 0, 0];
    udp[4..6].copy_from_slice(&((8 + reply.len()) as u16).to_be_bytes());
    udp.extend_from_slice(&reply);
    Out::Reply(frame(0x0800, &packet(ROUTER_IP, [255; 4], UDP, udp)))
}
