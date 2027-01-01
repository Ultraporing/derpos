//! The host's side of a virtual machine's network (`guest -n`): packets the machine's translator made go out, and what
//! comes for its ports is kept for it instead of being handled here. One machine at a time.

use super::*;
use crate::sync::Lock;
use crate::vm::guest::NAT_PORTS as PORTS;
use alloc::collections::VecDeque;
use core::ops::Range;

/// Is `port` one of a machine's translator? The host's own connections and sockets never take one, so that nothing of
/// the host's is captured while a machine runs.
pub fn guest_port(port: u16) -> bool {
    PORTS.contains(&port)
}

/// A random local port from above the translator's (RFC 6056): one that others cannot guess.
pub fn ephemeral_port() -> u16 {
    PORTS.end + u16::from_le_bytes(crate::rng::bytes::<2>()) % (60000 - PORTS.end)
}

struct Capture {
    ports: Range<u16>,
    /// Also TCP from other machines to ports the host does not use.
    listen: bool,
    packets: VecDeque<Vec<u8>>,
}

static CAPTURE: Lock<Option<Capture>> = Lock::new(None);
/// Packets that wait for the machine; more are dropped, as by a full card.
const WAITING: usize = 128;

/// Packets for `ports` belong to a machine while this lives.
pub struct GuestLink {
    address: Option<(Ip, Ip)>,
}

impl GuestLink {
    pub fn open(ports: Range<u16>, listen: bool) -> Result<GuestLink, &'static str> {
        let address = {
            let mut guard = NET.lock();
            let net = guard.as_mut().ok_or("no network card")?;
            net.reselect();
            (net.ip != [0; 4]).then_some((net.ip, net.dns)).ok_or("the host has no address")?
        };
        let mut capture = CAPTURE.lock();
        if capture.is_some() {
            return Err("another guest or DOS program uses the network");
        }
        *capture = Some(Capture { ports, listen, packets: VecDeque::new() });
        Ok(GuestLink { address: Some(address) })
    }

    pub fn host(&self) -> Option<(Ip, Ip)> {
        self.address
    }

    pub fn send(&mut self, packet: &[u8]) {
        let Some(to) = packet.get(16..20).and_then(|a| <Ip>::try_from(a).ok()) else { return };
        let mut guard = NET.lock();
        let Some(net) = guard.as_mut() else { return };
        // a changed address (another card, a new lease) is taken over
        self.address = Some((net.ip, net.dns));
        // never waits: a hostile machine must not hold the network up with addresses that do not answer. An unknown
        // neighbour is asked for and the packet dropped; the machine sends again
        let near = (0..4).all(|i| to[i] & net.mask[i] == net.ip[i] & net.mask[i]);
        let hop = if near { to } else { net.gateway };
        match net.arp.iter().find(|e| e.0 == hop).map(|e| e.1) {
            Some(mac) => {
                net.ethernet(mac, 0x0800, packet);
            }
            None => {
                net.arp_packet(1, [0; 6], hop, BROADCAST);
            }
        }
    }

    pub fn receive(&mut self) -> Option<Vec<u8>> {
        CAPTURE.lock().as_mut()?.packets.pop_front()
    }

    /// Takes the frames off the card.
    pub fn poll(&mut self) {
        if let Some(net) = NET.lock().as_mut() {
            net.poll();
        }
    }
}

impl Drop for GuestLink {
    fn drop(&mut self) {
        *CAPTURE.lock() = None;
    }
}

/// Is this IPv4 packet one of the machine's? Then it is kept for it. `peer`: it came from one other machine to this
/// one; `host_uses(port, remote_port)`: the host listens on the port or has this connection there.
pub(super) fn take(packet: &[u8], peer: bool, host_uses: impl Fn(u16, u16) -> bool) -> bool {
    let mut guard = CAPTURE.lock();
    let Some(capture) = guard.as_mut() else { return false };
    let header = usize::from(packet[0] & 15) * 4;
    let port = |at: usize| packet.get(header + at..header + at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let ours = match packet[9] {
        6 | 17 => port(2),
        // echo replies, by their identifier
        1 if packet.get(header) == Some(&0) => port(4),
        _ => None,
    };
    let incoming = capture.listen && peer && packet[9] == 6;
    let wanted = ours.is_some_and(|p| {
        capture.ports.contains(&p)
            || incoming && crate::vm::guest::nat_reachable(p) && port(0).is_some_and(|from| !host_uses(p, from))
    });
    if !wanted {
        return false;
    }
    if capture.packets.len() < WAITING {
        capture.packets.push_back(packet.to_vec());
    }
    true
}
