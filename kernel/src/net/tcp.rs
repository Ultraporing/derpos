//! TCP sockets.

use super::*;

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

/// Sends data and waits until it is acknowledged.
pub fn tcp_send(socket: Socket, data: &[u8]) -> Result<(), &'static str> {
    for chunk in data.chunks(1000) {
        let target = with_conn(socket, |net, at| net.conns[at].seq.wrapping_add(chunk.len() as u32))?;
        let mut acknowledged = false;
        for _ in 0..6 {
            with_conn(socket, |net, at| net.tcp_segment(at, 0x18, chunk, &[]))?; // push, ack
            let end = cpu::Deadline::after_ms(500);
            while !end.expired() {
                let seen = arrivals();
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
                pause(seen);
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
        let seen = arrivals();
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
        pause(seen);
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
