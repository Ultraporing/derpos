//! Networking: drivers for the Intel e1000 (the network card QEMU emulates by
//! default) and virtio-net, Ethernet, ARP, IPv4, ICMP echo, UDP, a DHCP client, a DNS resolver
//! and TCP with one connection at a time (stop and wait, no window scaling). Polled, no interrupts. If DHCP gets no answer the address of QEMU's
//! user network is used.

use crate::dma::Dma;
use crate::sync::Mutex;
use crate::{cpu, pci, println, task};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

const RX: usize = 32;
const TX: usize = 8;
const BUFFER: usize = 2048;

// registers
const CTRL: usize = 0x0000;
const STATUS: usize = 0x0008;
const IMC: usize = 0x00D8;
const RCTL: usize = 0x0100;
const TCTL: usize = 0x0400;
const TIPG: usize = 0x0410;
const RDBAL: usize = 0x2800;
const RDLEN: usize = 0x2808;
const RDH: usize = 0x2810;
const RDT: usize = 0x2818;
const TDBAL: usize = 0x3800;
const TDLEN: usize = 0x3808;
const TDH: usize = 0x3810;
const TDT: usize = 0x3818;
const MTA: usize = 0x5200;
const RAL0: usize = 0x5400;

pub type Ip = [u8; 4];
type Mac = [u8; 6];
const BROADCAST: Mac = [0xFF; 6];

/// The Intel e1000.
struct E1000 {
    base: usize,
    mac: Mac,
    rx: Dma,
    rx_buffers: Dma,
    tx: Dma,
    tx_buffers: Dma,
    rx_at: usize,
    tx_at: usize,
}

impl E1000 {
    fn read(&self, reg: usize) -> u32 {
        unsafe { ((self.base + reg) as *const u32).read_volatile() }
    }

    fn write(&self, reg: usize, value: u32) {
        unsafe { ((self.base + reg) as *mut u32).write_volatile(value) }
    }

    fn start(base: usize) -> Option<E1000> {
        let mut nic = E1000 {
            base,
            mac: [0; 6],
            rx: Dma::new(RX * 16)?,
            rx_buffers: Dma::new(RX * BUFFER)?,
            tx: Dma::new(TX * 16)?,
            tx_buffers: Dma::new(TX * BUFFER)?,
            rx_at: 0,
            tx_at: 0,
        };
        nic.write(IMC, !0);
        nic.write(CTRL, nic.read(CTRL) | 1 << 26); // reset
        let end = cpu::Deadline::after_ms(100);
        while nic.read(CTRL) & 1 << 26 != 0 {
            if end.expired() {
                return None;
            }
        }
        nic.write(IMC, !0);
        nic.write(CTRL, nic.read(CTRL) | 1 << 6 | 1 << 5); // link up, auto speed
        let (low, high) = (nic.read(RAL0), nic.read(RAL0 + 4));
        nic.mac = [low as u8, (low >> 8) as u8, (low >> 16) as u8, (low >> 24) as u8, high as u8, (high >> 8) as u8];
        if nic.mac == [0; 6] {
            return None;
        }
        for i in 0..128 {
            nic.write(MTA + 4 * i, 0);
        }
        // receive ring: every descriptor points at its buffer
        for i in 0..RX {
            let descriptor = (nic.rx.addr() + i as u64 * 16) as *mut u64;
            unsafe { descriptor.write_volatile(nic.rx_buffers.addr() + (i * BUFFER) as u64) }
        }
        nic.write(RDBAL, nic.rx.addr() as u32);
        nic.write(RDBAL + 4, (nic.rx.addr() >> 32) as u32);
        nic.write(RDLEN, (RX * 16) as u32);
        nic.write(RDH, 0);
        nic.write(RDT, (RX - 1) as u32);
        nic.write(RCTL, 1 << 1 | 1 << 15 | 1 << 26); // enable, accept broadcast, strip CRC
        nic.write(TDBAL, nic.tx.addr() as u32);
        nic.write(TDBAL + 4, (nic.tx.addr() >> 32) as u32);
        nic.write(TDLEN, (TX * 16) as u32);
        nic.write(TDH, 0);
        nic.write(TDT, 0);
        nic.write(TCTL, 1 << 1 | 1 << 3 | 0x10 << 4 | 0x40 << 12);
        nic.write(TIPG, 0x0060_200A);
        Some(nic)
    }

    fn link_up(&self) -> bool {
        self.read(STATUS) & 2 != 0
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        if frame.len() > 1514 {
            return false;
        }
        let slot = self.tx_at;
        let buffer = (self.tx_buffers.addr() as usize + slot * BUFFER) as *mut u8;
        let length = frame.len().max(60);
        unsafe {
            core::ptr::write_bytes(buffer, 0, length);
            core::ptr::copy_nonoverlapping(frame.as_ptr(), buffer, frame.len());
            let descriptor = (self.tx.addr() as usize + slot * 16) as *mut u8;
            (descriptor as *mut u64).write_volatile(buffer as u64);
            (descriptor.add(8) as *mut u16).write_volatile(length as u16);
            descriptor.add(11).write_volatile(0x0B); // end of packet, add CRC, report status
            descriptor.add(12).write_volatile(0);
            self.tx_at = (slot + 1) % TX;
            self.write(TDT, self.tx_at as u32);
            let end = cpu::Deadline::after_ms(100);
            while descriptor.add(12).read_volatile() & 1 == 0 {
                if end.expired() {
                    return false;
                }
            }
        }
        true
    }

    /// The next received frame, if any.
    fn receive(&mut self) -> Option<Vec<u8>> {
        let descriptor = (self.rx.addr() as usize + self.rx_at * 16) as *mut u8;
        unsafe {
            if descriptor.add(12).read_volatile() & 1 == 0 {
                return None;
            }
            let length = (descriptor.add(8) as *const u16).read_volatile() as usize;
            let buffer = (self.rx_buffers.addr() as usize + self.rx_at * BUFFER) as *const u8;
            let frame = core::slice::from_raw_parts(buffer, length.min(BUFFER)).to_vec();
            descriptor.add(12).write_volatile(0);
            self.write(RDT, self.rx_at as u32);
            self.rx_at = (self.rx_at + 1) % RX;
            Some(frame)
        }
    }
}

enum Nic {
    Intel(E1000),
    Virtio(crate::virtio::Net),
}

impl Nic {
    fn mac(&self) -> Mac {
        match self {
            Nic::Intel(n) => n.mac,
            Nic::Virtio(n) => n.mac,
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Nic::Intel(_) => "e1000",
            Nic::Virtio(_) => "virtio-net",
        }
    }

    fn link_up(&self) -> bool {
        match self {
            Nic::Intel(n) => n.link_up(),
            Nic::Virtio(_) => true,
        }
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        match self {
            Nic::Intel(n) => n.send(frame),
            Nic::Virtio(n) => n.send(frame),
        }
    }

    fn receive(&mut self) -> Option<Vec<u8>> {
        match self {
            Nic::Intel(n) => n.receive(),
            Nic::Virtio(n) => n.receive(),
        }
    }
}

struct Net {
    nic: Nic,
    ip: Ip,
    mask: Ip,
    gateway: Ip,
    arp: Vec<(Ip, Mac)>,
    replies: Vec<(u16, u16, Ip)>, // echo replies: identifier, sequence, sender
    next_id: u16,
    dns: Ip,
    dhcp: bool,
    udp: Vec<(u16, Ip, u16, Vec<u8>)>, // received datagrams: local port, sender, its port, data
    conns: Vec<Conn>,
    next_socket: u32,
}

/// A TCP connection.
struct Conn {
    id: u32,
    mac: Mac,
    remote: Ip,
    local_port: u16,
    remote_port: u16,
    state: u8, // 0 closed, 1 SYN sent, 2 established
    seq: u32,  // next sequence number to send
    ack: u32,  // next sequence number expected
    una: u32,  // oldest unacknowledged by the peer
    buffer: Vec<u8>,
    fin: bool,
}

static NET: Mutex<Option<Net>> = Mutex::new(None);

fn checksum(data: &[u8]) -> u16 {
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
    fn ethernet(&mut self, to: Mac, kind: u16, payload: &[u8]) -> bool {
        let mut frame = Vec::with_capacity(14 + payload.len());
        frame.extend_from_slice(&to);
        frame.extend_from_slice(&self.nic.mac());
        frame.extend_from_slice(&kind.to_be_bytes());
        frame.extend_from_slice(payload);
        self.nic.send(&frame)
    }

    fn arp_packet(&mut self, operation: u16, target_mac: Mac, target_ip: Ip, to: Mac) -> bool {
        let mut p = Vec::with_capacity(28);
        p.extend_from_slice(&[0, 1, 8, 0, 6, 4]);
        p.extend_from_slice(&operation.to_be_bytes());
        p.extend_from_slice(&self.nic.mac());
        p.extend_from_slice(&self.ip);
        p.extend_from_slice(&target_mac);
        p.extend_from_slice(&target_ip);
        self.ethernet(to, 0x0806, &p)
    }

    fn ipv4(&mut self, to: Mac, destination: Ip, protocol: u8, payload: &[u8]) -> bool {
        let mut p = alloc::vec![0x45, 0, 0, 0, 0, 0, 0x40, 0, 64, protocol, 0, 0];
        p[2..4].copy_from_slice(&((20 + payload.len()) as u16).to_be_bytes());
        p.extend_from_slice(&self.ip);
        p.extend_from_slice(&destination);
        let sum = checksum(&p);
        p[10..12].copy_from_slice(&sum.to_be_bytes());
        p.extend_from_slice(payload);
        self.ethernet(to, 0x0800, &p)
    }

    fn handle(&mut self, frame: &[u8]) {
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
                    } else if self.arp.len() < 64 {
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
                let (source, destination): (Ip, Ip) =
                    (body[12..16].try_into().unwrap(), body[16..20].try_into().unwrap());
                if self.ip != [0; 4] && destination != self.ip && destination != [255; 4] {
                    return;
                }
                let payload = &body[header..total];
                if body[9] == 6 {
                    self.tcp_input(source, payload);
                    return;
                }
                if body[9] == 17 && payload.len() >= 8 && self.udp.len() < 16 {
                    let length = (u16::from_be_bytes([payload[4], payload[5]]) as usize).clamp(8, payload.len());
                    self.udp.push((
                        u16::from_be_bytes([payload[2], payload[3]]),
                        source,
                        u16::from_be_bytes([payload[0], payload[1]]),
                        payload[8..length].to_vec(),
                    ));
                    return;
                }
                if body[9] == 1 && payload.len() >= 8 && checksum(payload) == 0 {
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

    fn tcp_segment(&mut self, at: usize, flags: u8, data: &[u8], options: &[u8]) -> bool {
        let Some(c) = self.conns.get(at) else { return false };
        let (mac, remote) = (c.mac, c.remote);
        let mut p = Vec::with_capacity(20 + options.len() + data.len());
        p.extend_from_slice(&c.local_port.to_be_bytes());
        p.extend_from_slice(&c.remote_port.to_be_bytes());
        p.extend_from_slice(&c.seq.to_be_bytes());
        p.extend_from_slice(&(if flags & 0x10 != 0 { c.ack } else { 0 }).to_be_bytes());
        p.push(((20 + options.len()) as u8 / 4) << 4);
        p.push(flags);
        p.extend_from_slice(&16384u16.to_be_bytes()); // window
        p.extend_from_slice(&[0, 0, 0, 0]);
        p.extend_from_slice(options);
        p.extend_from_slice(data);
        let sum = tcp_checksum(self.ip, remote, &p);
        p[16..18].copy_from_slice(&sum.to_be_bytes());
        self.ipv4(mac, remote, 6, &p)
    }

    fn tcp_input(&mut self, source: Ip, segment: &[u8]) {
        let local = self.ip;
        if segment.len() < 20 || tcp_checksum(source, local, segment) != 0 {
            return;
        }
        let (sport, dport) =
            (u16::from_be_bytes([segment[0], segment[1]]), u16::from_be_bytes([segment[2], segment[3]]));
        let Some(at) =
            self.conns.iter().position(|c| c.remote == source && c.remote_port == sport && c.local_port == dport)
        else {
            return;
        };
        let c = &mut self.conns[at];
        let (seq, ack) = (
            u32::from_be_bytes(segment[4..8].try_into().unwrap()),
            u32::from_be_bytes(segment[8..12].try_into().unwrap()),
        );
        let (offset, flags) = ((segment[12] >> 4) as usize * 4, segment[13]);
        if offset < 20 || offset > segment.len() {
            return;
        }
        let data = &segment[offset..];
        if flags & 4 != 0 {
            c.state = 0; // reset
            return;
        }
        match c.state {
            1 if flags & 0x12 == 0x12 && ack == c.seq.wrapping_add(1) => {
                c.ack = seq.wrapping_add(1);
                c.seq = ack; // the SYN used one number
                c.una = ack;
                c.state = 2;
                self.tcp_segment(at, 0x10, &[], &[]);
            }
            2 => {
                if flags & 0x10 != 0 && ack.wrapping_sub(c.una) < 1 << 31 {
                    c.una = ack;
                }
                let mut reply = false;
                if !data.is_empty() {
                    if seq == c.ack && c.buffer.len() < 1 << 20 {
                        c.buffer.extend_from_slice(data);
                        c.ack = c.ack.wrapping_add(data.len() as u32);
                    }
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

    fn udp_send(&mut self, to: Mac, destination: Ip, source_port: u16, port: u16, data: &[u8]) -> bool {
        let mut p = Vec::with_capacity(8 + data.len());
        p.extend_from_slice(&source_port.to_be_bytes());
        p.extend_from_slice(&port.to_be_bytes());
        p.extend_from_slice(&((8 + data.len()) as u16).to_be_bytes());
        p.extend_from_slice(&[0, 0]); // no checksum
        p.extend_from_slice(data);
        self.ipv4(to, destination, 17, &p)
    }

    /// The next datagram for `port`, waiting up to `ms`.
    fn udp_wait(&mut self, port: u16, ms: u64, mut wanted: impl FnMut(&Ip, &[u8]) -> bool) -> Option<(Ip, Vec<u8>)> {
        let end = cpu::Deadline::after_ms(ms);
        loop {
            self.poll();
            if let Some(at) = self.udp.iter().position(|d| d.0 == port && wanted(&d.1, &d.3)) {
                let datagram = self.udp.remove(at);
                return Some((datagram.1, datagram.3));
            }
            if end.expired() {
                return None;
            }
            task::sleep(1);
        }
    }

    /// Asks a DHCP server for an address. True if the answer was applied.
    fn dhcp(&mut self) -> bool {
        let xid = (cpu::ticks() as u32).wrapping_mul(2654435761) ^ 0x4445_5250;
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
        success
    }

    fn poll(&mut self) {
        while let Some(frame) = self.nic.receive() {
            self.handle(&frame);
        }
    }

    /// The MAC address for `ip` on the local network, asking if needed.
    fn resolve(&mut self, ip: Ip) -> Option<Mac> {
        let hop = if (0..4).all(|i| ip[i] & self.mask[i] == self.ip[i] & self.mask[i]) { ip } else { self.gateway };
        for _ in 0..3 {
            if let Some(entry) = self.arp.iter().find(|e| e.0 == hop) {
                return Some(entry.1);
            }
            self.arp_packet(1, [0; 6], hop, BROADCAST);
            for _ in 0..40 {
                task::sleep(1);
                self.poll();
                if self.arp.iter().any(|e| e.0 == hop) {
                    break;
                }
            }
        }
        self.arp.iter().find(|e| e.0 == hop).map(|e| e.1)
    }
}

/// The TCP checksum, with the pseudo header. Zero for a good segment.
fn tcp_checksum(source: Ip, destination: Ip, segment: &[u8]) -> u16 {
    let mut p = Vec::with_capacity(12 + segment.len());
    p.extend_from_slice(&source);
    p.extend_from_slice(&destination);
    p.extend_from_slice(&[0, 6]);
    p.extend_from_slice(&(segment.len() as u16).to_be_bytes());
    p.extend_from_slice(segment);
    checksum(&p)
}

struct Lease {
    kind: u8,
    address: Ip,
    server: Ip,
    mask: Option<Ip>,
    router: Option<Ip>,
    dns: Option<Ip>,
}

/// A DHCP message of kind 1 (discover) or 3 (request).
fn dhcp_message(mac: Mac, xid: u32, kind: u8, request: Option<(Ip, Ip)>) -> Vec<u8> {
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

fn dhcp_parse(m: &[u8], xid: u32) -> Option<Lease> {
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
fn skip_name(m: &[u8], mut at: usize) -> Option<usize> {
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

pub fn init() {
    let mut cards = Vec::new();
    pci::for_each(|f| {
        // 82540EM and 82545EM, and virtio network cards
        if matches!(f.read(0), 0x100E_8086 | 0x100F_8086) || crate::virtio::Net::matches(f) {
            cards.push(f);
        }
    });
    for f in cards {
        let nic = if crate::virtio::Net::matches(f) {
            crate::virtio::Net::start(f).map(Nic::Virtio)
        } else {
            let base = (f.read(0x10) & !0xF) as usize;
            if base == 0 {
                continue;
            }
            f.write(4, f.read(4) & 0xFFFF | 6); // memory space and bus master
            E1000::start(base).map(Nic::Intel)
        };
        match nic {
            Some(nic) => {
                *NET.lock() = Some(Net {
                    nic,
                    ip: [10, 0, 2, 15],
                    mask: [255, 255, 255, 0],
                    gateway: [10, 0, 2, 2],
                    arp: Vec::new(),
                    replies: Vec::new(),
                    next_id: 1,
                    dns: [10, 0, 2, 3],
                    dhcp: false,
                    udp: Vec::new(),
                    conns: Vec::new(),
                    next_socket: 1,
                });
                if let Some(net) = NET.lock().as_mut() {
                    net.dhcp();
                }
                return;
            }
            None => println!("net: the network card could not be started"),
        }
    }
}

pub fn ip_text(ip: Ip) -> String {
    let mut s = String::new();
    let _ = write!(s, "{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
    s
}

pub fn parse_ip(text: &str) -> Option<Ip> {
    let mut parts = text.split('.');
    let mut ip = [0u8; 4];
    for byte in &mut ip {
        *byte = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(ip)
}

/// A line about the network card, or None without one.
pub fn status() -> Option<String> {
    let mut net = NET.lock();
    let net = net.as_mut()?;
    let m = net.nic.mac();
    Some(alloc::format!(
        "{} {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}, link {}, address {} ({}), gateway {}, DNS {}",
        net.nic.name(),
        m[0],
        m[1],
        m[2],
        m[3],
        m[4],
        m[5],
        if net.nic.link_up() { "up" } else { "down" },
        ip_text(net.ip),
        if net.dhcp { "DHCP" } else { "static" },
        ip_text(net.gateway),
        ip_text(net.dns)
    ))
}

/// Sends one echo request and waits for the answer. Returns the time in ticks.
pub fn ping(destination: Ip, sequence: u16) -> Result<u64, &'static str> {
    let mut guard = NET.lock();
    let net = guard.as_mut().ok_or("no network card")?;
    let mac = net.resolve(destination).ok_or("no answer to the address request")?;
    let id = net.next_id;
    net.next_id = net.next_id.wrapping_add(1);
    let mut echo = alloc::vec![8, 0, 0, 0];
    echo.extend_from_slice(&id.to_be_bytes());
    echo.extend_from_slice(&sequence.to_be_bytes());
    echo.extend_from_slice(b"DerpOS ping data");
    let sum = checksum(&echo);
    echo[2..4].copy_from_slice(&sum.to_be_bytes());
    let start = cpu::ticks();
    net.replies.clear();
    if !net.ipv4(mac, destination, 1, &echo) {
        return Err("could not send");
    }
    while cpu::ticks() - start < 2 * cpu::TIMER_HZ {
        net.poll();
        if net.replies.iter().any(|r| r.0 == id && r.1 == sequence && r.2 == destination) {
            return Ok(cpu::ticks() - start);
        }
        task::sleep(1);
    }
    Err("timed out")
}

/// Asks the DHCP server again.
pub fn renew() -> bool {
    NET.lock().as_mut().is_some_and(|net| net.dhcp())
}

/// An address for a name: a dotted number as it is, or an A record from the DNS server.
pub fn resolve(name: &str) -> Result<Ip, &'static str> {
    if let Some(ip) = parse_ip(name) {
        return Ok(ip);
    }
    let valid = !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|l| {
            (1..=63).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        });
    if !valid {
        return Err("not an address or a valid name");
    }
    let mut guard = NET.lock();
    let net = guard.as_mut().ok_or("no network card")?;
    let server = net.dns;
    let mac = net.resolve(server).ok_or("no answer from the network (DNS server not reachable)")?;
    static PORT: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(49152);
    for attempt in 0..2 {
        let port = PORT.fetch_add(1, core::sync::atomic::Ordering::Relaxed) | 0xC000;
        let id = (cpu::ticks() as u16).wrapping_add(attempt);
        let mut query = Vec::new();
        query.extend_from_slice(&id.to_be_bytes());
        query.extend_from_slice(&[1, 0, 0, 1, 0, 0, 0, 0, 0, 0]); // ask recursively, one question
        for label in name.split('.') {
            query.push(label.len() as u8);
            query.extend_from_slice(label.as_bytes());
        }
        query.extend_from_slice(&[0, 0, 1, 0, 1]); // type A, class IN
        net.udp_send(mac, server, port, 53, &query);
        let Some((_, answer)) =
            net.udp_wait(port, 2000, |from, d| *from == server && d.len() >= 12 && d[0..2] == id.to_be_bytes())
        else {
            continue;
        };
        if answer[2] & 0x80 == 0 || answer[3] & 15 != 0 {
            return Err("the name does not exist");
        }
        let (questions, answers) =
            (u16::from_be_bytes([answer[4], answer[5]]), u16::from_be_bytes([answer[6], answer[7]]));
        let mut at = 12;
        for _ in 0..questions {
            at = skip_name(&answer, at).ok_or("damaged DNS answer")? + 4;
        }
        for _ in 0..answers {
            at = skip_name(&answer, at).ok_or("damaged DNS answer")?;
            let record = answer.get(at..at + 10).ok_or("damaged DNS answer")?;
            let (kind, class, length) = (
                u16::from_be_bytes([record[0], record[1]]),
                u16::from_be_bytes([record[2], record[3]]),
                u16::from_be_bytes([record[8], record[9]]) as usize,
            );
            let data = answer.get(at + 10..at + 10 + length).ok_or("damaged DNS answer")?;
            if kind == 1 && class == 1 && length == 4 {
                return Ok(data.try_into().unwrap());
            }
            at += 10 + length;
        }
        return Err("the name has no address");
    }
    Err("no answer from the DNS server")
}

/// One open TCP connection.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Socket(u32);

/// Runs `f` on the connection while holding the network lock only for that moment,
/// so that other connections (and threads) are served while this one waits.
fn with_conn<T>(socket: Socket, f: impl FnOnce(&mut Net, usize) -> T) -> Result<T, &'static str> {
    let mut guard = NET.lock();
    let net = guard.as_mut().ok_or("no network card")?;
    let at = net.conns.iter().position(|c| c.id == socket.0).ok_or("not connected")?;
    Ok(f(net, at))
}

/// Opens a connection. Waits up to three seconds.
pub fn tcp_connect(destination: Ip, port: u16) -> Result<Socket, &'static str> {
    let id = {
        let mut guard = NET.lock();
        let net = guard.as_mut().ok_or("no network card")?;
        if net.conns.len() >= 8 {
            return Err("too many connections");
        }
        let mac = net.resolve(destination).ok_or("no answer to the address request")?;
        static PORT: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(40000);
        let local_port = PORT.fetch_add(1, core::sync::atomic::Ordering::Relaxed) % 20000 + 40000;
        let start = (cpu::ticks() as u32).wrapping_mul(2654435761);
        let id = net.next_socket;
        net.next_socket += 1;
        net.conns.push(Conn {
            id,
            mac,
            remote: destination,
            local_port,
            remote_port: port,
            state: 1,
            seq: start,
            ack: 0,
            una: start,
            buffer: Vec::new(),
            fin: false,
        });
        id
    };
    let socket = Socket(id);
    for _ in 0..3 {
        with_conn(socket, |net, at| net.tcp_segment(at, 0x02, &[], &[2, 4, 0x05, 0xB4]))?; // SYN, maximum segment size 1460
        let end = cpu::Deadline::after_ms(1000);
        while !end.expired() {
            let state = with_conn(socket, |net, _| {
                net.poll();
                net.conns.iter().find(|c| c.id == id).map_or(0, |c| c.state)
            })?;
            if state == 2 {
                return Ok(socket);
            }
            if state == 0 {
                forget(id);
                return Err("connection refused");
            }
            task::sleep(1);
        }
    }
    forget(id);
    Err("no answer from the server")
}

fn forget(id: u32) {
    if let Some(net) = NET.lock().as_mut() {
        net.conns.retain(|c| c.id != id);
    }
}

/// Sends data and waits until it is acknowledged.
pub fn tcp_send(socket: Socket, data: &[u8]) -> Result<(), &'static str> {
    for chunk in data.chunks(1000) {
        let target = with_conn(socket, |net, at| net.conns[at].seq.wrapping_add(chunk.len() as u32))?;
        let mut acknowledged = false;
        for _ in 0..6 {
            with_conn(socket, |net, at| net.tcp_segment(at, 0x18, chunk, &[]))?; // push, ack
            let end = cpu::Deadline::after_ms(500);
            while !end.expired() {
                let state = with_conn(socket, |net, _| {
                    net.poll();
                    let c = net.conns.iter().find(|c| c.id == socket.0);
                    c.map(|c| (c.state, c.una))
                })?;
                match state {
                    Some((2, una)) => {
                        if una == target {
                            acknowledged = true;
                            break;
                        }
                    }
                    _ => return Err("connection lost"),
                }
                task::sleep(1);
            }
            if acknowledged {
                break;
            }
        }
        if !acknowledged {
            return Err("the server does not acknowledge");
        }
        with_conn(socket, |net, at| net.conns[at].seq = target)?;
    }
    Ok(())
}

/// Received data: Ok(Some) with bytes, Ok(None) when the server has closed,
/// Err after `ms` without anything.
pub fn tcp_receive(socket: Socket, ms: u64) -> Result<Option<Vec<u8>>, &'static str> {
    let end = cpu::Deadline::after_ms(ms);
    loop {
        let got = with_conn(socket, |net, _| {
            net.poll();
            let c = net.conns.iter_mut().find(|c| c.id == socket.0)?;
            if !c.buffer.is_empty() {
                Some(Some(core::mem::take(&mut c.buffer)))
            } else if c.fin || c.state == 0 {
                Some(None)
            } else {
                None
            }
        })?;
        if let Some(result) = got {
            return Ok(result);
        }
        if end.expired() {
            return Err("timed out");
        }
        task::sleep(1);
    }
}

pub fn tcp_close(socket: Socket) {
    let open = with_conn(socket, |net, at| {
        let c = &net.conns[at];
        if c.state == 2 {
            let target = c.seq.wrapping_add(1);
            net.tcp_segment(at, 0x11, &[], &[]); // FIN, ack
            Some(target)
        } else {
            None
        }
    });
    if let Ok(Some(target)) = open {
        let end = cpu::Deadline::after_ms(1000);
        while !end.expired() {
            let waiting = with_conn(socket, |net, _| {
                net.poll();
                net.conns.iter().any(|c| c.id == socket.0 && c.state == 2 && c.una != target)
            });
            if waiting != Ok(true) {
                break;
            }
            task::sleep(1);
        }
    }
    forget(socket.0);
}
