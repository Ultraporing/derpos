//! Ping sockets: `socket(AF_INET, SOCK_DGRAM or SOCK_RAW, IPPROTO_ICMP)` and the same with ICMPv6. Only echo requests
//! go out, with an identifier the kernel chose, and only the replies to them come back. A datagram socket reads the
//! ICMP message with its own identifier (its port) in it; a raw one of IPv4 reads the whole packet, with the
//! identifier the program wrote. This machine (127.0.0.1, ::1, its own address) answers by itself; IPv6 reaches
//! nothing else.

use super::*;
use crate::net;
use addr::Addr;
use alloc::collections::VecDeque;
use inet::Count;

pub(super) const IPPROTO_ICMP: u64 = 1;
pub(super) const IPPROTO_ICMPV6: u64 = 58;
const EPERM: i64 = -1;
const MSG_ERRQUEUE: u64 = 0x2000;
/// Replies of this machine that wait to be read; more are lost, as datagrams are.
const WAITING: usize = 16;

#[derive(Default)]
struct State {
    peer: Option<Addr>,
    /// The identifier a raw socket's program wrote into its last request.
    own: [u8; 2],
    /// Replies of this machine: sender and ICMP message.
    here: VecDeque<(Addr, Vec<u8>)>,
    arrivals: u64,
    timeout: u64,
}

pub(in super::super) struct Ping {
    pub(super) raw: bool,
    pub(super) v6: bool,
    pub(super) nonblock: AtomicBool,
    /// The identifier on the wire.
    id: u16,
    state: Lock<State>,
    count: Arc<Count>,
}

impl Drop for Ping {
    fn drop(&mut self) {
        net::echo_release(self.id);
        self.count.close();
    }
}

fn checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = data.chunks(2).map(|c| u32::from(c[0]) << 8 | c.get(1).map_or(0, |&b| u32::from(b))).sum();
    while sum > 0xFFFF {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

impl Ping {
    pub(super) fn new(raw: bool, v6: bool, nonblock: bool, count: &Arc<Count>) -> Result<Ping, i64> {
        if !count.open() {
            return Err(EMFILE);
        }
        Ok(Ping {
            raw,
            v6,
            nonblock: AtomicBool::new(nonblock),
            id: net::echo_claim(),
            state: Lock::new(State::default()),
            count: count.clone(),
        })
    }

    pub(super) fn set_timeout(&self, ticks: u64) {
        self.state.lock().timeout = ticks;
    }

    /// The address of `bind` and `connect`: the port in it means nothing.
    fn address(&self, raw: &[u8]) -> Result<Addr, i64> {
        Addr::parse(raw, self.v6)
    }

    /// `bind`: this machine's addresses or any; nothing is kept.
    pub(super) fn bind(&self, raw: &[u8]) -> i64 {
        match self.address(raw) {
            Ok(a) if a.is_any() || a.is_loopback() || a.v4().is_some() && a.v4() == net::own_ip() => 0,
            Ok(_) => EADDRNOTAVAIL,
            Err(e) => e,
        }
    }

    pub(super) fn connect(&self, raw: &[u8]) -> i64 {
        if raw.starts_with(&[0, 0]) {
            self.state.lock().peer = None;
            return 0;
        }
        match self.address(raw) {
            Ok(to) => {
                self.state.lock().peer = Some(to);
                0
            }
            Err(e) => e,
        }
    }

    pub(super) fn peer(&self) -> Option<Addr> {
        self.state.lock().peer
    }

    /// The address `getsockname` gives: the port is the identifier of a datagram socket.
    pub(super) fn name(&self) -> Addr {
        let ip = if self.v6 { [0; 16] } else { Addr::v4_of([0; 4], 0).ip };
        Addr { ip, port: if self.raw { 0 } else { self.id } }
    }

    /// The network peer replies are taken from.
    fn filter(state: &State) -> Option<net::Ip> {
        state.peer.and_then(|p| p.v4())
    }

    pub(super) fn waiting(&self) -> usize {
        let state = self.state.lock();
        if let Some((_, message)) = state.here.front() {
            return message.len();
        }
        let filter = Self::filter(&state);
        drop(state);
        net::echo_take(self.id, filter, true).map_or(0, |p| p.len())
    }

    pub(super) fn ready(&self, events: i16) -> i16 {
        const IN: i16 = 1;
        const OUT: i16 = 4;
        events & (OUT | if self.waiting() > 0 { IN } else { 0 })
    }

    pub(super) fn activity(&self) -> u64 {
        self.waiting(); // takes in what the card has
        self.state.lock().arrivals + net::echo_arrivals(self.id)
    }

    /// The ICMP message of a reply as the program reads it: with its identifier, the sum made right again.
    fn as_read(&self, state: &State, message: &mut [u8]) {
        if self.raw {
            message[4..6].copy_from_slice(&state.own);
        } else {
            message[4..6].copy_from_slice(&self.id.to_be_bytes());
        }
        message[2..4].fill(0);
        if !self.v6 {
            let sum = checksum(message);
            message[2..4].copy_from_slice(&sum.to_be_bytes());
        }
    }

    /// The next reply: its sender and what is read.
    fn take(&self, keep: bool) -> Option<(Addr, Vec<u8>)> {
        let mut state = self.state.lock();
        let here = if keep { state.here.front().cloned() } else { state.here.pop_front() };
        let filter = Self::filter(&state);
        // a socket that talks to this machine takes nothing from the network
        let local = state.peer.is_some_and(|p| p.is_loopback()) || self.v6;
        drop(state);
        let (from, mut data, header) = match here {
            Some((from, message)) if self.raw && !self.v6 => {
                let mut packet = alloc::vec![0x45, 0, 0, 0, 0, 0, 0x40, 0, 64, 1, 0, 0];
                packet[2..4].copy_from_slice(&((20 + message.len()) as u16).to_be_bytes());
                let ip = from.v4().unwrap_or([127, 0, 0, 1]);
                packet.extend_from_slice(&ip);
                packet.extend_from_slice(&ip);
                let sum = checksum(&packet);
                packet[10..12].copy_from_slice(&sum.to_be_bytes());
                packet.extend_from_slice(&message);
                (from, packet, 20)
            }
            Some((from, message)) => (from, message, 0),
            None if local => return None,
            None => {
                let packet = net::echo_take(self.id, filter, keep)?;
                let ip = [packet[12], packet[13], packet[14], packet[15]];
                let header = usize::from(packet[0] & 15) * 4;
                (Addr::v4_of(ip, 0), packet, header)
            }
        };
        self.as_read(&self.state.lock(), &mut data[header..]);
        if !self.raw {
            data.drain(..header);
        }
        Some((from, data))
    }
}

impl Process {
    pub(super) fn ping_send(&mut self, sock: &Ping, data: &[u8], to: Option<&[u8]>) -> i64 {
        let to = match to {
            Some(raw) => match sock.address(raw) {
                Ok(to) => to,
                Err(e) => return e,
            },
            None => match sock.peer() {
                Some(peer) => peer,
                None => return EDESTADDRREQ,
            },
        };
        if data.len() > net::ECHO_MAX {
            return EMSGSIZE;
        }
        // an echo request and nothing else
        let request = if sock.v6 { 128 } else { 8 };
        if data.len() < 8 || data[0] != request || data[1] != 0 {
            return if sock.raw { EPERM } else { EINVAL };
        }
        let own = [data[4], data[5]];
        sock.state.lock().own = own;
        let mine = to.v4().is_some() && to.v4() == net::own_ip();
        if to.is_loopback() || to.is_any() || mine {
            let v4 = to.v4().is_some();
            let from = if to.is_any() { Addr::loopback(v4, 0) } else { Addr { ip: to.ip, port: 0 } };
            let mut reply = data.to_vec();
            reply[0] = if sock.v6 { 129 } else { 0 };
            let mut state = sock.state.lock();
            if state.here.len() < WAITING {
                state.here.push_back((from, reply));
                state.arrivals += 1;
            }
            drop(state);
            task::wake(key(&*self.shared.events));
            return data.len() as i64;
        }
        // one other machine at a time, and nothing of IPv6
        let Some(ip) = to.v4().filter(|ip| !sock.v6 && (1..224).contains(&ip[0])) else { return ENETUNREACH };
        self.own.unlock();
        let sent = net::echo_send(ip, sock.id, data);
        self.own.lock();
        match sent {
            Ok(()) => data.len() as i64,
            Err(_) => ENETUNREACH,
        }
    }

    /// Waits for a reply: what is read, its sender and its full length.
    pub(super) fn ping_receive(&mut self, sock: &Ping, max: usize, flags: u64) -> Result<(Vec<u8>, Addr, usize), i64> {
        // there is no queue of errors: nothing is told about requests that got lost
        if flags & MSG_ERRQUEUE != 0 {
            return Err(EAGAIN);
        }
        let start = cpu::ticks();
        loop {
            if let Some((from, mut data)) = sock.take(flags & MSG_PEEK != 0) {
                let whole = data.len();
                data.truncate(max);
                return Ok((data, from, whole));
            }
            let timeout = sock.state.lock().timeout;
            if flags & MSG_DONTWAIT != 0 || sock.nonblock.load(Ordering::Acquire) {
                return Err(EAGAIN);
            }
            if timeout != 0 && cpu::ticks() >= start + timeout {
                return Err(EAGAIN);
            }
            if self.interrupted() {
                return Err(EINTR);
            }
            self.sleep_unlocked(key(&*self.shared.events));
        }
    }
}
