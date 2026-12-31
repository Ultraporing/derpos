//! What the sockets of programs (process/sock) need of the stack: nothing here waits for a peer. A dropped socket is
//! only noted (`tcp_abandon`), since it may be dropped with interrupts off; `reap` closes it later.

use super::*;
use crate::sync::Lock;

static ABANDONED: Lock<Vec<Socket>> = Lock::new(Vec::new());

/// What `tcp_take` found.
pub enum Taken {
    Data(Vec<u8>),
    Nothing,
    /// The peer has closed and everything was read.
    End,
    /// Reset, or no such connection.
    Lost,
}

/// Up to `max` received bytes; `keep` leaves them there.
pub fn tcp_take(socket: Socket, max: usize, keep: bool) -> Taken {
    let mut guard = NET.lock();
    let Some(net) = guard.as_mut() else { return Taken::Lost };
    net.poll();
    let Some(c) = net.conns.iter_mut().find(|c| c.id == socket.0) else { return Taken::Lost };
    if !c.buffer.is_empty() {
        let n = c.buffer.len().min(max);
        return Taken::Data(if keep { c.buffer[..n].to_vec() } else { c.buffer.drain(..n).collect() });
    }
    match (c.fin, c.state) {
        (true, _) => Taken::End,
        (false, 0) => Taken::Lost,
        _ => Taken::Nothing,
    }
}

/// (bytes waiting, closed or reset by the peer, a number that moves whenever something arrives).
pub fn tcp_status(socket: Socket) -> (usize, bool, u32) {
    let mut guard = NET.lock();
    let Some(net) = guard.as_mut() else { return (0, true, 0) };
    net.poll();
    let found = net.conns.iter().find(|c| c.id == socket.0);
    found.map_or((0, true, 0), |c| (c.buffer.len(), c.fin || c.state == 0, c.ack))
}

/// Did a reset end the connection?
pub fn tcp_was_reset(socket: Socket) -> bool {
    let guard = NET.lock();
    let Some(net) = guard.as_ref() else { return false };
    net.conns.iter().find(|c| c.id == socket.0).is_some_and(|c| c.state == 0 && !c.fin)
}

/// Sends the FIN and goes on; the connection stays for what the peer still sends.
pub fn tcp_shutdown(socket: Socket) {
    let mut guard = NET.lock();
    let Some(net) = guard.as_mut() else { return };
    if let Some(at) = net.conns.iter().position(|c| c.id == socket.0 && c.state == 2) {
        net.tcp_segment(at, 0x11, &[], &[]);
        net.conns[at].seq = net.conns[at].seq.wrapping_add(1);
    }
}

pub fn tcp_abandon(socket: Socket) {
    ABANDONED.lock().push(socket);
}

/// Is there something for `reap` to do?
pub fn reap_pending() -> bool {
    !ABANDONED.lock().is_empty() || !CLOSED.lock().is_empty() || super::listen::unlisten_pending()
}

/// The local ports of programs' datagram sockets, with how many datagrams have arrived for each.
static PORTS: Lock<Vec<(u16, u64)>> = Lock::new(Vec::new());
/// Ports of closed sockets whose datagrams are still queued.
static CLOSED: Lock<Vec<u16>> = Lock::new(Vec::new());

/// Takes `port` for one socket; false if another has it.
pub fn udp_claim(port: u16) -> bool {
    {
        let mut ports = PORTS.lock();
        if ports.iter().any(|p| p.0 == port) {
            return false;
        }
        ports.push((port, 0));
    }
    // what arrived before belongs to whoever had the port then
    if let Some(net) = NET.lock().as_mut() {
        net.poll();
        net.udp.retain(|d| d.0 != port);
    }
    true
}

/// A random source port that no other socket has.
pub fn udp_claim_any() -> u16 {
    loop {
        // the sockets of all runs are far fewer than the 16384 ports to choose from
        let port = super::udp::source_port();
        if udp_claim(port) {
            return port;
        }
    }
}

/// The socket of `port` is gone (may be called with interrupts off).
pub fn udp_release(port: u16) {
    PORTS.lock().retain(|p| p.0 != port);
    CLOSED.lock().push(port);
}

/// A datagram for `port` has arrived (from the stack).
pub(super) fn udp_arrived(port: u16) {
    if let Some(p) = PORTS.lock().iter_mut().find(|p| p.0 == port) {
        p.1 += 1;
    }
}

/// A count that grows with each datagram for `port`, for edge triggered epolls.
pub fn udp_arrivals(port: u16) -> u64 {
    PORTS.lock().iter().find(|p| p.0 == port).map_or(0, |p| p.1)
}

/// Closes and forgets the abandoned connections. A FIN that was sent before (shutdown) is sent once more with the next
/// number, which the peer drops; the connection is gone here either way.
pub fn reap() {
    super::listen::close_abandoned();
    let gone = core::mem::take(&mut *ABANDONED.lock());
    let closed = core::mem::take(&mut *CLOSED.lock());
    if gone.is_empty() && closed.is_empty() {
        return;
    }
    let mut guard = NET.lock();
    let Some(net) = guard.as_mut() else { return };
    // unless another socket has taken the port by now
    net.udp.retain(|d| !closed.contains(&d.0) || PORTS.lock().iter().any(|p| p.0 == d.0));
    for socket in gone {
        if let Some(at) = net.conns.iter().position(|c| c.id == socket.0) {
            if net.conns[at].state == 2 {
                net.tcp_segment(at, 0x11, &[], &[]);
            }
            net.conns.remove(at);
        }
    }
}

/// One datagram from `source` to `destination:port`.
pub fn udp_send(destination: Ip, source: u16, port: u16, data: &[u8]) -> Result<(), &'static str> {
    let mut guard = NET.lock();
    let net = guard.as_mut().ok_or("no network card")?;
    let mac = net.resolve(destination).ok_or("no answer to the address request")?;
    if net.udp_send(mac, destination, source, port, data) { Ok(()) } else { Err("could not send") }
}

/// The oldest datagram for `port`, only of `from` if given: its sender and data. `keep` leaves it there.
pub fn udp_take(port: u16, from: Option<(Ip, u16)>, keep: bool) -> Option<(Ip, u16, Vec<u8>)> {
    let mut guard = NET.lock();
    let net = guard.as_mut()?;
    net.poll();
    let at = net.udp.iter().position(|d| d.0 == port && from.is_none_or(|f| f == (d.1, d.2)))?;
    let d = if keep { net.udp[at].clone() } else { net.udp.remove(at) };
    Some((d.1, d.2, d.3))
}

/// The card in use, for a program's lists of interfaces and routes.
pub struct Interface {
    pub mac: [u8; 6],
    /// All zero: no address yet.
    pub ip: Ip,
    pub mask: Ip,
    /// All zero: none.
    pub gateway: Ip,
    /// The address and the gateway came from DHCP.
    pub dhcp: bool,
    pub link: bool,
}

pub fn interface() -> Option<Interface> {
    let mut guard = NET.lock();
    let net = guard.as_mut()?;
    net.reselect();
    let (mac, link) = (net.nic.mac(), net.nic.link_up());
    Some(Interface { mac, ip: net.ip, mask: net.mask, gateway: net.gateway, dhcp: net.dhcp, link })
}

/// This machine's address, if it has one.
pub fn own_ip() -> Option<Ip> {
    let mut guard = NET.lock();
    let net = guard.as_mut()?;
    net.reselect();
    Some(net.ip).filter(|ip| *ip != [0; 4])
}

/// The name server in use, for a program's resolver.
pub fn dns_server() -> Option<Ip> {
    let mut guard = NET.lock();
    let net = guard.as_mut()?;
    net.reselect();
    Some(net.dns)
}
