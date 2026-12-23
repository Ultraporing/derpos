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
    let id = {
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
        });
        id
    };
    let socket = Socket(id);
    for _ in 0..3 {
        with_conn(socket, |net, at| net.tcp_segment(at, 0x02, &[], &[2, 4, 0x05, 0xB4]))?; // SYN, maximum segment size 1460
        let end = cpu::Deadline::after_ms(1000);
        while !end.expired() {
            let seen = arrivals();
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
            pause(seen);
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

/// Most bytes in flight, whatever window the peer offers.
pub(super) const MAX_IN_FLIGHT: usize = 16 * 1024;

/// Sends `data` with as many segments in flight as the peer's window allows (at most `MAX_IN_FLIGHT`); after 500 ms
/// without progress everything from the oldest unacknowledged byte is sent again (go back N), six times at most.
pub fn tcp_send(socket: Socket, data: &[u8]) -> Result<(), &'static str> {
    let base = with_conn(socket, |net, at| net.conns[at].seq)?;
    let (mut sent, mut tries) = (0usize, 0);
    // over all of it: a peer that acknowledges a byte now and then would otherwise hold the sender for hours
    let overall = cpu::Deadline::after_ms(30_000 + data.len() as u64 / 4);
    loop {
        if overall.expired() {
            return Err("the server takes the data too slowly");
        }
        let (acked, window, mss) = with_conn(socket, |net, at| {
            let c = &net.conns[at];
            ((c.una.wrapping_sub(base) as usize).min(sent), c.window as usize, c.mss)
        })?;
        if acked == data.len() {
            return Ok(());
        }
        // fill the window (at least one byte, even if the peer announced none: a window probe)
        let limit = window.min(MAX_IN_FLIGHT).max(1);
        while sent < data.len() && sent - acked < limit {
            let n = mss.min(data.len() - sent).min(limit - (sent - acked));
            let chunk = &data[sent..sent + n];
            with_conn(socket, |net, at| {
                net.conns[at].seq = base.wrapping_add(sent as u32);
                net.tcp_segment(at, 0x18, chunk, &[]); // push, ack
                net.conns[at].seq = base.wrapping_add((sent + n) as u32);
            })?;
            sent += n;
        }
        // wait for progress
        let end = cpu::Deadline::after_ms(500);
        let progress = loop {
            let seen = arrivals();
            let state = with_conn(socket, |net, _| {
                net.poll();
                net.conns.iter().find(|c| c.id == socket.0).map(|c| (c.state, c.una))
            })?;
            match state {
                Some((2, una)) if (una.wrapping_sub(base) as usize).min(sent) > acked => break true,
                Some((2, _)) => {}
                _ => return Err("connection lost"),
            }
            if end.expired() {
                break false;
            }
            pause(seen);
        };
        if progress {
            tries = 0;
        } else {
            tries += 1;
            if tries > 6 {
                return Err("the server does not acknowledge");
            }
            sent = acked; // send again from the oldest unacknowledged byte
        }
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
