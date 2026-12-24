//! Route netlink, as far as `ip` and `getifaddrs` need it: the links and addresses of the loopback and the one
//! network card are dumped, and the IPv4 routes of the card. Nothing can be changed. A request is answered at once into a short queue of the socket.

use super::*;
use alloc::collections::VecDeque;

pub(in super::super) const AF_NETLINK: u64 = 16;
/// Answers that wait to be read, and requests looked at in one send.
const ANSWERS: usize = 8;
const REQUESTS: usize = 4;

const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NEWLINK: u16 = 16;
const GETLINK: u16 = 18;
const NEWADDR: u16 = 20;
const GETADDR: u16 = 22;
const NEWROUTE: u16 = 24;
const GETROUTE: u16 = 26;
const MULTI: u16 = 2;
const ACK: u16 = 4;
const DUMP: u16 = 0x300;
const ENODEV: i32 = -19;

/// `struct sockaddr_nl` of the port `pid` (0: the kernel).
pub(super) fn address(pid: u32) -> Vec<u8> {
    let mut raw = alloc::vec![0u8; 12];
    raw[0] = AF_NETLINK as u8;
    raw[4..8].copy_from_slice(&pid.to_le_bytes());
    raw
}

pub(in super::super) struct Netlink {
    pub(super) nonblock: AtomicBool,
    pub(super) pid: u32,
    queue: Lock<VecDeque<Vec<u8>>>,
    arrived: AtomicU64,
}

/// An interface as the dumps tell it.
struct Link {
    index: u32,
    name: &'static str,
    kind: u16,
    flags: u32,
    mtu: u32,
    mac: [u8; 6],
    broadcast: [u8; 6],
    /// (family, address, prefix length, broadcast of IPv4)
    addresses: Vec<(u8, Vec<u8>, u8, Option<[u8; 4]>)>,
}

fn links() -> Vec<Link> {
    const UP: u32 = 1;
    const BROADCAST: u32 = 2;
    const LOOPBACK: u32 = 8;
    const RUNNING: u32 = 0x40;
    const MULTICAST: u32 = 0x1000;
    const LOWER_UP: u32 = 0x10000;
    let mut one = [0u8; 16];
    one[15] = 1;
    let mut links = alloc::vec![Link {
        index: 1,
        name: "lo",
        kind: 772,
        flags: UP | LOOPBACK | RUNNING | LOWER_UP,
        mtu: 65536,
        mac: [0; 6],
        broadcast: [0; 6],
        addresses: alloc::vec![(2, alloc::vec![127, 0, 0, 1], 8, None), (10, one.to_vec(), 128, None)],
    }];
    if let Some(crate::net::Interface { mac, ip, mask, link: up, .. }) = crate::net::interface() {
        let mut addresses = Vec::new();
        if ip != [0; 4] {
            let broadcast = core::array::from_fn(|i| ip[i] | !mask[i]);
            let prefix = u32::from_be_bytes(mask).count_ones() as u8;
            addresses.push((2, ip.to_vec(), prefix, Some(broadcast)));
        }
        let carrier = if up { RUNNING | LOWER_UP } else { 0 };
        let flags = UP | BROADCAST | MULTICAST | carrier;
        links.push(Link { index: 2, name: "eth0", kind: 1, flags, mtu: 1500, mac, broadcast: [0xFF; 6], addresses });
    }
    links
}

/// An attribute: length, type, data, padded to 4 bytes.
fn attribute(out: &mut Vec<u8>, kind: u16, data: &[u8]) {
    out.extend_from_slice(&((4 + data.len()) as u16).to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(data);
    out.resize(out.len().next_multiple_of(4), 0);
}

fn name_of(link: &Link) -> Vec<u8> {
    [link.name.as_bytes(), &[0]].concat()
}

/// One message with its `struct nlmsghdr`.
fn message(out: &mut Vec<u8>, kind: u16, flags: u16, seq: u32, pid: u32, body: &[u8]) {
    out.extend_from_slice(&((16 + body.len()) as u32).to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&pid.to_le_bytes());
    out.extend_from_slice(body);
    out.resize(out.len().next_multiple_of(4), 0);
}

/// `struct ifinfomsg` and its attributes.
fn link_body(link: &Link) -> Vec<u8> {
    let mut body = alloc::vec![0u8; 2];
    body.extend_from_slice(&link.kind.to_le_bytes());
    body.extend_from_slice(&link.index.to_le_bytes());
    body.extend_from_slice(&link.flags.to_le_bytes());
    body.extend_from_slice(&[0; 4]);
    attribute(&mut body, 3, &name_of(link));
    attribute(&mut body, 1, &link.mac);
    attribute(&mut body, 2, &link.broadcast);
    attribute(&mut body, 4, &link.mtu.to_le_bytes());
    attribute(&mut body, 13, &1000u32.to_le_bytes()); // queue length
    let state: u8 = if link.kind == 772 {
        0
    } else if link.flags & 0x40 != 0 {
        6
    } else {
        2
    };
    attribute(&mut body, 16, &[state]);
    body
}

/// `struct ifaddrmsg` and its attributes.
fn address_body(link: &Link, (family, ip, prefix, broadcast): &(u8, Vec<u8>, u8, Option<[u8; 4]>)) -> Vec<u8> {
    let scope = if link.kind == 772 { 254 } else { 0 };
    let mut body = alloc::vec![*family, *prefix, 0x80, scope];
    body.extend_from_slice(&link.index.to_le_bytes());
    attribute(&mut body, 1, ip);
    if *family == 2 {
        attribute(&mut body, 2, ip);
        attribute(&mut body, 3, &name_of(link));
    }
    if let Some(broadcast) = broadcast {
        attribute(&mut body, 4, broadcast);
    }
    body
}

/// `struct rtmsg` and its attributes: a unicast route of the main table through `eth0` to `destination`/`prefix`.
fn route_body(destination: [u8; 4], prefix: u8, protocol: u8, scope: u8, extra: &[(u16, [u8; 4])]) -> Vec<u8> {
    const MAIN: u8 = 254;
    const UNICAST: u8 = 1;
    let mut body = alloc::vec![2, prefix, 0, 0, MAIN, protocol, scope, UNICAST, 0, 0, 0, 0];
    attribute(&mut body, 15, &u32::from(MAIN).to_le_bytes());
    if prefix != 0 {
        attribute(&mut body, 1, &destination);
    }
    extra.iter().for_each(|(kind, value)| attribute(&mut body, *kind, value));
    attribute(&mut body, 4, &2u32.to_le_bytes()); // the card's index
    body
}

/// The default route and that of the card's own network, as far as it has an address. Loopback has none in the main
/// table, and there is no IPv6 on the network.
fn routes() -> Vec<Vec<u8>> {
    const GATEWAY: u16 = 5;
    const SOURCE: u16 = 7;
    const KERNEL: u8 = 2;
    const BOOT: u8 = 3;
    const DHCP: u8 = 16;
    const UNIVERSE: u8 = 0;
    const LINK: u8 = 253;
    let Some(card) = crate::net::interface().filter(|c| c.ip != [0; 4]) else { return Vec::new() };
    let mut routes = Vec::new();
    if card.gateway != [0; 4] {
        let how = if card.dhcp { DHCP } else { BOOT };
        routes.push(route_body([0; 4], 0, how, UNIVERSE, &[(GATEWAY, card.gateway)]));
    }
    // a mask of nothing names no network (and would read as a second default route)
    let prefix = u32::from_be_bytes(card.mask).leading_ones();
    if prefix != 0 {
        let network = (u32::from_be_bytes(card.ip) & (u32::MAX << (32 - prefix))).to_be_bytes();
        routes.push(route_body(network, prefix as u8, KERNEL, LINK, &[(SOURCE, card.ip)]));
    }
    routes
}

fn error(seq: u32, pid: u32, code: i32, header: &[u8]) -> Vec<u8> {
    let mut body = code.to_le_bytes().to_vec();
    body.extend_from_slice(header);
    let mut out = Vec::new();
    message(&mut out, NLMSG_ERROR, 0, seq, pid, &body);
    out
}

/// The index or name a request for one link asks for.
fn wanted(link: &Link, body: &[u8]) -> bool {
    let index = body.get(4..8).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
    if index != 0 {
        return index == link.index;
    }
    let mut at = 16;
    while let Some(head) = body.get(at..at + 4) {
        let length = u16::from_le_bytes([head[0], head[1]]) as usize;
        if length < 4 {
            break;
        }
        if u16::from_le_bytes([head[2], head[3]]) == 3 {
            return body.get(at + 4..at + length).is_some_and(|n| n == name_of(link).as_slice());
        }
        at += length.next_multiple_of(4);
    }
    false
}

/// The datagrams that answer one request.
fn answers(request: &[u8], pid: u32) -> Vec<Vec<u8>> {
    let kind = u16::from_le_bytes([request[4], request[5]]);
    let flags = u16::from_le_bytes([request[6], request[7]]);
    let seq = u32::from_le_bytes(request[8..12].try_into().unwrap());
    let body = &request[16..];
    let dump = flags & DUMP == DUMP;
    let family = body.first().copied().unwrap_or(0);
    let mut out = Vec::new();
    match kind {
        GETLINK if dump => {
            links().iter().for_each(|l| message(&mut out, NEWLINK, MULTI, seq, pid, &link_body(l)));
        }
        GETLINK => {
            return match links().iter().find(|l| wanted(l, body)) {
                Some(link) => {
                    message(&mut out, NEWLINK, 0, seq, pid, &link_body(link));
                    alloc::vec![out]
                }
                None => alloc::vec![error(seq, pid, ENODEV, &request[..16])],
            };
        }
        GETADDR if dump => {
            for link in links() {
                for address in link.addresses.iter().filter(|a| family == 0 || a.0 == family) {
                    message(&mut out, NEWADDR, MULTI, seq, pid, &address_body(&link, address));
                }
            }
        }
        GETROUTE if dump && matches!(family, 0 | 2) => {
            routes().iter().for_each(|r| message(&mut out, NEWROUTE, MULTI, seq, pid, r));
        }
        GETROUTE if dump => {}
        _ if flags & ACK != 0 || kind >= NEWLINK => {
            return alloc::vec![error(seq, pid, EOPNOTSUPP as i32, &request[..16])];
        }
        _ => return Vec::new(),
    }
    let mut done = Vec::new();
    message(&mut done, NLMSG_DONE, MULTI, seq, pid, &0u32.to_le_bytes());
    if out.is_empty() { alloc::vec![done] } else { alloc::vec![out, done] }
}

impl Netlink {
    pub(super) fn new(nonblock: bool, pid: u32) -> Netlink {
        Netlink { nonblock: AtomicBool::new(nonblock), pid, queue: Lock::default(), arrived: AtomicU64::new(0) }
    }

    /// Takes the requests in `data` and queues their answers.
    pub(super) fn send(&self, mut data: &[u8]) {
        for _ in 0..REQUESTS {
            let Some(head) = data.get(..16) else { break };
            let length = u32::from_le_bytes(head[..4].try_into().unwrap()) as usize;
            if length < 16 || length > data.len() {
                break;
            }
            for answer in answers(&data[..length], self.pid) {
                let mut queue = self.queue.lock();
                if queue.len() < ANSWERS {
                    queue.push_back(answer);
                    self.arrived.fetch_add(1, Ordering::AcqRel);
                }
            }
            data = data.get(length.next_multiple_of(4)..).unwrap_or(&[]);
        }
    }

    /// The oldest answer; `keep` leaves it there.
    pub(super) fn take(&self, keep: bool) -> Option<Vec<u8>> {
        let mut queue = self.queue.lock();
        if keep { queue.front().cloned() } else { queue.pop_front() }
    }

    pub(super) fn waiting(&self) -> usize {
        self.queue.lock().front().map_or(0, Vec::len)
    }

    pub(super) fn ready(&self, events: i16) -> i16 {
        events & (4 | if self.queue.lock().is_empty() { 0 } else { 1 })
    }

    pub(super) fn activity(&self) -> u64 {
        self.arrived.load(Ordering::Acquire)
    }
}
