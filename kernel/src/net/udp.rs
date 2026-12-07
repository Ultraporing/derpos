//! One UDP request and its answer (used for the time protocol).

use super::*;
use core::sync::atomic::{AtomicU16, Ordering};

/// Sends `request` to `server:port` and returns the first answer from that server and port, waiting `ms`.
pub fn udp_exchange(server: Ip, port: u16, request: &[u8], ms: u64) -> Result<Vec<u8>, &'static str> {
    static SOURCE: AtomicU16 = AtomicU16::new(51000);
    let mut guard = NET.lock();
    let net = guard.as_mut().ok_or("no network card")?;
    let mac = net.resolve(server).ok_or("no answer from the network (server not reachable)")?;
    let source = SOURCE.fetch_add(1, Ordering::Relaxed) | 0xC000;
    if !net.udp_send(mac, server, source, port, request) {
        return Err("could not send");
    }
    let wanted = |from: &Ip, _: &[u8]| *from == server;
    net.udp_wait(source, ms, wanted).map(|(_, data)| data).ok_or("no answer from the server")
}
