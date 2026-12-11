//! One UDP request and its answer (used for the time protocol and DNS). The network lock is held only while
//! sending and while polling the card, never while sleeping, so other users of the network (the shell, the web
//! client) are not blocked for seconds by a slow server.

use super::*;

/// The next datagram for `port` that `wanted` (sender address, sender port, data) accepts, waiting up to `ms`.
pub(super) fn wait_for(port: u16, ms: u64, mut wanted: impl FnMut(&Ip, u16, &[u8]) -> bool) -> Option<(Ip, Vec<u8>)> {
    let end = cpu::Deadline::after_ms(ms);
    loop {
        let seen = arrivals();
        {
            let mut guard = NET.lock();
            let net = guard.as_mut()?;
            net.poll();
            if let Some(at) = net.udp.iter().position(|d| d.0 == port && wanted(&d.1, d.2, &d.3)) {
                let datagram = net.udp.remove(at);
                return Some((datagram.1, datagram.3));
            }
        }
        if end.expired() {
            return None;
        }
        pause(seen);
    }
}

/// A random source port for one request (49152-65535, RFC 6056): with the random DNS id it makes a forged answer
/// a guess of about 30 bits instead of a few tries (Kaminsky's cache poisoning).
pub(super) fn source_port() -> u16 {
    u16::from_le_bytes(crate::rng::bytes::<2>()) | 0xC000
}

/// Sends `request` to `server:port` and returns the first answer from that server and port, waiting `ms`.
pub fn udp_exchange(server: Ip, port: u16, request: &[u8], ms: u64) -> Result<Vec<u8>, &'static str> {
    let source = source_port();
    {
        let mut guard = NET.lock();
        let net = guard.as_mut().ok_or("no network card")?;
        let mac = net.resolve(server).ok_or("no answer from the network (server not reachable)")?;
        if !net.udp_send(mac, server, source, port, request) {
            return Err("could not send");
        }
    }
    wait_for(source, ms, |from, from_port, _| *from == server && from_port == port)
        .map(|(_, data)| data)
        .ok_or("no answer from the server")
}
