//! TCP sockets.

use super::*;

/// One open TCP connection.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Socket(pub(super) u32);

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
    tcp_connect_from(destination, port, 0)
}

/// As `tcp_connect`, from the local port `bound` (0: a random one).
pub fn tcp_connect_from(destination: Ip, port: u16, bound: u16) -> Result<Socket, &'static str> {
    let socket = tcp_connect_start(destination, port, bound)?;
    loop {
        let seen = arrivals();
        match tcp_connect_poll(socket) {
            Connecting::Open => return Ok(socket),
            Connecting::Refused => return Err("connection refused"),
            Connecting::TimedOut => return Err("no answer from the server"),
            Connecting::Pending => pause(seen),
        }
    }
}

/// How long one SYN waits for its answer, and how many are sent.
const SYN_MS: u64 = 1000;
const SYNS: u8 = 3;

/// What became of a connection that `tcp_connect_start` opened.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Connecting {
    Pending,
    Open,
    /// A reset came; the connection is forgotten, as after `TimedOut`.
    Refused,
    TimedOut,
}

/// Sends the SYN of a new connection and does not wait for the answer (only the address request before it may wait).
pub fn tcp_connect_start(destination: Ip, port: u16, bound: u16) -> Result<Socket, &'static str> {
    let mut guard = NET.lock();
    let net = guard.as_mut().ok_or("no network card")?;
    if net.conns.len() >= 8 {
        return Err("too many connections");
    }
    let mac = net.resolve(destination).ok_or("no answer to the address request")?;
    // a random local port (RFC 6056) that no open connection uses: a counter lets others guess the next one
    let local_port = loop {
        if bound != 0 {
            if net.conns.iter().any(|c| c.local_port == bound && c.remote == destination && c.remote_port == port) {
                return Err("address in use");
            }
            break bound;
        }
        let port = super::ephemeral_port();
        if !net.conns.iter().any(|c| c.local_port == port) {
            break port;
        }
    };
    // a random initial sequence number (RFC 6528): one guessed from the clock lets others inject data
    let start = u32::from_le_bytes(crate::rng::bytes::<4>());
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
        window: 0,
        mss: 536,
        buffer: Vec::new(),
        reasm: Default::default(),
        fin: false,
        syn: (cpu::Deadline::after_ms(SYN_MS), 1),
    });
    net.syn(net.conns.len() - 1);
    Ok(Socket(id))
}

impl Net {
    /// A SYN with the maximum segment size 1460.
    fn syn(&mut self, at: usize) {
        self.tcp_segment(at, 0x02, &[], &[2, 4, 0x05, 0xB4]);
    }
}

/// Takes in what arrived and says how the connection is doing; a lost SYN is sent again.
pub fn tcp_connect_poll(socket: Socket) -> Connecting {
    let mut guard = NET.lock();
    let Some(net) = guard.as_mut() else { return Connecting::Refused };
    net.poll();
    let Some(at) = net.conns.iter().position(|c| c.id == socket.0) else { return Connecting::Refused };
    let (expired, tries) = (net.conns[at].syn.0.expired(), net.conns[at].syn.1);
    match net.conns[at].state {
        1 if !expired => Connecting::Pending,
        1 if tries < SYNS => {
            net.conns[at].syn = (cpu::Deadline::after_ms(SYN_MS), tries + 1);
            net.syn(at);
            Connecting::Pending
        }
        2 => Connecting::Open,
        state => {
            net.conns.remove(at);
            if state == 0 { Connecting::Refused } else { Connecting::TimedOut }
        }
    }
}

fn forget(id: u32) {
    if let Some(net) = NET.lock().as_mut() {
        net.conns.retain(|c| c.id != id);
    }
}

/// Most bytes in flight, whatever window the peer offers.
pub(super) const MAX_IN_FLIGHT: usize = 16 * 1024;

/// How far a send has come: see `tcp_send_step`.
pub struct Sending {
    base: u32,
    sent: usize,
    tries: u32,
    /// Without progress until then, everything from the oldest unacknowledged byte is sent again.
    again: cpu::Deadline,
    acked: usize,
    /// Over all of it: a peer that acknowledges a byte now and then would otherwise hold the sender for hours.
    overall: cpu::Deadline,
}

/// Begins to send `length` bytes; nothing leaves yet.
pub fn tcp_send_start(socket: Socket, length: usize) -> Result<Sending, &'static str> {
    let base = with_conn(socket, |net, at| net.conns[at].seq)?;
    let (again, overall) = (cpu::Deadline::after_ms(500), cpu::Deadline::after_ms(30_000 + length as u64 / 4));
    Ok(Sending { base, sent: 0, tries: 0, again, acked: 0, overall })
}

/// Does what can be done now, without waiting: takes in what arrived and fills the peer's window (at most
/// `MAX_IN_FLIGHT`; go back N after 500 ms without progress, six times at most). Some when all of `data` is
/// acknowledged, or the send failed.
pub fn tcp_send_step(socket: Socket, data: &[u8], s: &mut Sending) -> Option<Result<(), &'static str>> {
    let seen = with_conn(socket, |net, _| {
        net.poll();
        let c = net.conns.iter().find(|c| c.id == socket.0)?;
        // behind `base`: bytes of a send that was given up are still unacknowledged
        let acked = (c.una.wrapping_sub(s.base) as i32).max(0) as usize;
        Some((c.state, acked.min(s.sent), c.window as usize, c.mss))
    });
    let (acked, window, mss) = match seen {
        Ok(Some((_, acked, ..))) if acked == data.len() => return Some(Ok(())),
        Ok(Some((2, acked, window, mss))) => (acked, window, mss),
        _ => return Some(Err("connection lost")),
    };
    if s.overall.expired() {
        return Some(Err("the server takes the data too slowly"));
    }
    if acked > s.acked {
        (s.acked, s.tries, s.again) = (acked, 0, cpu::Deadline::after_ms(500));
    } else if s.sent > acked && s.again.expired() {
        s.tries += 1;
        if s.tries > 6 {
            return Some(Err("the server does not acknowledge"));
        }
        s.sent = acked; // send again from the oldest unacknowledged byte
        s.again = cpu::Deadline::after_ms(500);
    }
    // fill the window (at least one byte, even if the peer announced none: a window probe)
    let limit = window.min(MAX_IN_FLIGHT).max(1);
    while s.sent < data.len() && s.sent - acked < limit {
        let n = mss.min(data.len() - s.sent).min(limit - (s.sent - acked));
        let chunk = &data[s.sent..s.sent + n];
        let (base, sent) = (s.base, s.sent);
        let gone = with_conn(socket, |net, at| {
            net.conns[at].seq = base.wrapping_add(sent as u32);
            net.tcp_segment(at, 0x18, chunk, &[]); // push, ack
            net.conns[at].seq = base.wrapping_add((sent + n) as u32);
        });
        if gone.is_err() {
            return Some(Err("connection lost"));
        }
        s.sent += n;
    }
    None
}

/// Sends `data` and waits until the peer has all of it (`tcp_send_step`).
pub fn tcp_send(socket: Socket, data: &[u8]) -> Result<(), &'static str> {
    let mut sending = tcp_send_start(socket, data.len())?;
    loop {
        let seen = arrivals();
        if let Some(result) = tcp_send_step(socket, data, &mut sending) {
            return result;
        }
        pause(seen);
    }
}

/// Received data: Ok(Some) with bytes, Ok(None) when the server has closed,
/// Err after a reset or after `ms` without anything.
pub fn tcp_receive(socket: Socket, ms: u64) -> Result<Option<Vec<u8>>, &'static str> {
    let end = cpu::Deadline::after_ms(ms);
    loop {
        let seen = arrivals();
        let got = with_conn(socket, |net, _| {
            net.poll();
            let c = net.conns.iter_mut().find(|c| c.id == socket.0)?;
            if !c.buffer.is_empty() {
                Some(Ok(Some(core::mem::take(&mut c.buffer))))
            } else if c.fin {
                Some(Ok(None))
            } else if c.state == 0 {
                Some(Err("the connection was reset"))
            } else {
                None
            }
        })?;
        if let Some(result) = got {
            return result;
        }
        if end.expired() {
            return Err("timed out");
        }
        pause(seen);
    }
}

pub fn tcp_close(socket: Socket) {
    let open = with_conn(socket, |net, at| {
        let c = &net.conns[at];
        if c.state == 2 {
            let target = c.seq.wrapping_add(1);
            net.tcp_segment(at, 0x11, &[], &[]); // FIN, ack
            net.conns[at].seq = target; // the FIN used one number; its acknowledgement is waited for
            Some(target)
        } else {
            None
        }
    });
    if let Ok(Some(target)) = open {
        let end = cpu::Deadline::after_ms(1000);
        while !end.expired() {
            let seen = arrivals();
            let waiting = with_conn(socket, |net, _| {
                net.poll();
                net.conns.iter().any(|c| c.id == socket.0 && c.state == 2 && c.una != target)
            });
            if waiting != Ok(true) {
                break;
            }
            pause(seen);
        }
    }
    forget(socket.0);
}
