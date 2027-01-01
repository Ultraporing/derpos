//! Listening TCP ports of programs' sockets. Whatever arrives here is from anyone on the network: only a SYN to a port
//! a program listens on is answered, half-open and waiting connections are few and expire, and inbound connections
//! never take the last places of the stack, which stay for the machine's own requests.

use super::stack::Segment;
use super::*;
use crate::sync::Lock;
use alloc::collections::VecDeque;

/// Listening ports at a time.
const LISTENERS: usize = 4;
/// Connections that wait to be accepted, per port.
const BACKLOG: usize = 4;
/// Half-open connections per port; a flood pushes the oldest out.
const HALF_OPEN: usize = 8;
/// How long a SYN waits for the ACK that completes it.
const HALF_MS: u64 = 10_000;
/// Inbound connections only take three quarters of the stack's places.
fn inbound() -> usize {
    super::send::connections() * 3 / 4
}

/// Listeners whose socket is gone (it may have been dropped with interrupts off).
static ABANDONED: Lock<Vec<u32>> = Lock::new(Vec::new());

struct Half {
    peer: (Ip, u16),
    mac: Mac,
    /// Our initial sequence number and the peer's.
    iss: u32,
    irs: u32,
    mss: usize,
    deadline: cpu::Deadline,
}

pub(super) struct Listener {
    id: u32,
    port: u16,
    backlog: usize,
    half: Vec<Half>,
    /// Established connections that were not accepted yet.
    ready: VecDeque<u32>,
    /// Connections that became ready, for edge triggered epolls.
    arrived: u64,
}

/// An accepted connection and who is at its other end.
pub struct Accepted {
    pub socket: Socket,
    pub peer: (Ip, u16),
}

impl Net {
    /// A segment that belongs to no connection. True if it completed one, which then handles the segment.
    pub(super) fn listen_input(&mut self, source: Ip, mac: Mac, s: &Segment) -> bool {
        // from one other machine, to this one: never to or from everybody or a group
        if self.ip == [0; 4] || source == self.ip || matches!(source[0], 0 | 127 | 224..) || mac[0] & 1 != 0 {
            return false;
        }
        let Some(at) = self.listeners.iter().position(|l| l.port == s.dport) else { return false };
        let peer = (source, s.sport);
        self.listeners[at].half.retain(|h| !h.deadline.expired());
        let found = self.listeners[at].half.iter().position(|h| h.peer == peer);
        match s.flags & 0x17 {
            0x02 => {
                let half = &mut self.listeners[at].half;
                let (iss, irs) = match found {
                    // the peer sent its SYN again: the same answer
                    Some(i) if half[i].irs == s.seq => (half[i].iss, s.seq),
                    _ => {
                        if let Some(i) = found {
                            half.remove(i);
                        } else if half.len() >= HALF_OPEN {
                            half.remove(0);
                        }
                        let iss = u32::from_le_bytes(crate::rng::bytes::<4>());
                        let deadline = cpu::Deadline::after_ms(HALF_MS);
                        half.push(Half { peer, mac, iss, irs: s.seq, mss: s.mss.unwrap_or(536), deadline });
                        (iss, s.seq)
                    }
                };
                let answer = [2, 4, 0x05, 0xB4]; // maximum segment size 1460
                self.segment(mac, source, (s.dport, s.sport), (iss, irs.wrapping_add(1)), 0x12, &[], &answer);
                false
            }
            0x10 => {
                let Some(i) = found else { return false };
                let h = &self.listeners[at].half[i];
                if s.ack != h.iss.wrapping_add(1) || s.seq != h.irs.wrapping_add(1) {
                    return false;
                }
                // connections that were reset while they waited make room again
                self.drop_dead();
                self.make_room(inbound());
                if self.listeners[at].ready.len() >= self.listeners[at].backlog || self.conns.len() >= inbound() {
                    return false; // the peer sends it again with its data
                }
                let h = self.listeners[at].half.remove(i);
                let id = self.next_socket;
                self.next_socket += 1;
                self.conns.push(Conn {
                    id,
                    mac: h.mac,
                    remote: source,
                    local_port: s.dport,
                    remote_port: s.sport,
                    state: 2,
                    seq: s.ack,
                    ack: s.seq,
                    una: s.ack,
                    window: s.window,
                    mss: h.mss,
                    buffer: Vec::new(),
                    reasm: Default::default(),
                    fin: false,
                    syn: (cpu::Deadline::after_ms(0), 0),
                    tx: Default::default(),
                });
                self.listeners[at].ready.push_back(id);
                self.listeners[at].arrived += 1;
                true
            }
            flags if flags & 0x04 != 0 => {
                if let Some(i) = found.filter(|&i| self.listeners[at].half[i].irs.wrapping_add(1) == s.seq) {
                    self.listeners[at].half.remove(i);
                }
                false
            }
            _ => false,
        }
    }
}

impl Net {
    /// Does the host listen on `port`, or have a connection from it to `peer`?
    pub(super) fn uses(&self, port: u16, peer: (Ip, u16)) -> bool {
        self.listeners.iter().any(|l| l.port == port)
            || self.conns.iter().any(|c| c.state != 0 && c.local_port == port && (c.remote, c.remote_port) == peer)
    }

    /// Forgets the waiting connections that are no longer open, and their places in the stack with them.
    fn drop_dead(&mut self) {
        let conns = &mut self.conns;
        for listener in &mut self.listeners {
            listener.ready.retain(|id| {
                let Some(at) = conns.iter().position(|c| c.id == *id) else { return false };
                let open = conns[at].state == 2;
                if !open {
                    conns.remove(at);
                }
                open
            });
        }
    }
}

/// Listens on `port`; None if it is taken or all places are.
pub fn tcp_listen(port: u16, backlog: usize) -> Option<u32> {
    super::userland::reap();
    let mut guard = NET.lock();
    let net = guard.as_mut()?;
    if net.listeners.len() >= LISTENERS || net.listeners.iter().any(|l| l.port == port) {
        return None;
    }
    let id = net.next_socket;
    net.next_socket += 1;
    let backlog = backlog.clamp(1, BACKLOG);
    net.listeners.push(Listener { id, port, backlog, half: Vec::new(), ready: VecDeque::new(), arrived: 0 });
    Some(id)
}

/// The oldest connection that waits.
pub fn tcp_accept(listener: u32) -> Option<Accepted> {
    let mut guard = NET.lock();
    let net = guard.as_mut()?;
    net.poll();
    let l = net.listeners.iter_mut().find(|l| l.id == listener)?;
    while let Some(id) = l.ready.pop_front() {
        if let Some(c) = net.conns.iter().find(|c| c.id == id) {
            return Some(Accepted { socket: Socket(id), peer: (c.remote, c.remote_port) });
        }
    }
    None
}

/// (whether a connection waits, how many ever did).
pub fn tcp_waiting(listener: u32) -> (bool, u64) {
    let mut guard = NET.lock();
    let Some(net) = guard.as_mut() else { return (false, 0) };
    net.poll();
    net.listeners.iter().find(|l| l.id == listener).map_or((false, 0), |l| (!l.ready.is_empty(), l.arrived))
}

/// The socket is gone (may be called with interrupts off); `reap` closes the port.
pub fn tcp_unlisten(listener: u32) {
    ABANDONED.lock().push(listener);
}

pub(super) fn unlisten_pending() -> bool {
    !ABANDONED.lock().is_empty()
}

/// Closes abandoned ports and the connections nobody accepted.
pub(super) fn close_abandoned() {
    let gone = core::mem::take(&mut *ABANDONED.lock());
    if gone.is_empty() {
        return;
    }
    let mut guard = NET.lock();
    let Some(net) = guard.as_mut() else { return };
    while let Some(at) = net.listeners.iter().position(|l| gone.contains(&l.id)) {
        for id in net.listeners.remove(at).ready {
            if let Some(c) = net.conns.iter().position(|c| c.id == id) {
                net.tcp_segment(c, 0x04, &[], &[]); // reset: nobody will read it
                net.conns.remove(c);
            }
        }
    }
}
