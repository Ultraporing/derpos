//! The guest's network: what the translator answers itself, what it lets out and what it lets back in.

use super::guestdisk::nat::{GUEST_IP, Ip, Nat, Out, PORTS};

const HOST: Ip = [10, 0, 2, 15];
const DNS: Ip = [10, 0, 2, 3];
const SERVER: Ip = [93, 184, 216, 34];

fn sum(parts: &[&[u8]]) -> u16 {
    let mut total = 0u32;
    for part in parts {
        for pair in part.chunks(2) {
            total += u32::from(u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)]));
        }
    }
    while total > 0xFFFF {
        total = (total & 0xFFFF) + (total >> 16);
    }
    !(total as u16)
}

/// An IPv4 packet with a UDP datagram.
fn udp(source: Ip, to: Ip, from_port: u16, to_port: u16, data: &[u8]) -> Vec<u8> {
    let mut p = vec![0x45, 0, 0, 0, 0, 0, 0, 0, 64, 17, 0, 0];
    p[2..4].copy_from_slice(&((28 + data.len()) as u16).to_be_bytes());
    p.extend_from_slice(&source);
    p.extend_from_slice(&to);
    p.extend_from_slice(&from_port.to_be_bytes());
    p.extend_from_slice(&to_port.to_be_bytes());
    p.extend_from_slice(&((8 + data.len()) as u16).to_be_bytes());
    p.extend_from_slice(&[0, 0]);
    p.extend_from_slice(data);
    p
}

fn framed(packet: Vec<u8>) -> Vec<u8> {
    [&[0u8; 12][..], &[8, 0], &packet].concat()
}

fn sent(nat: &mut Nat, packet: Vec<u8>) -> Option<Vec<u8>> {
    match nat.outbound(&framed(packet), HOST, DNS) {
        Out::Send(p) => Some(p),
        _ => None,
    }
}

#[test]
fn flows_go_out_from_the_host_and_only_their_answers_come_back() {
    let mut nat = Nat::default();
    let out = sent(&mut nat, udp(GUEST_IP, SERVER, 5000, 53, b"ask")).unwrap();
    assert_eq!(out[12..16], HOST);
    assert_eq!(sum(&[&out[..20]]), 0);
    let port = u16::from_be_bytes([out[20], out[21]]);
    assert!(PORTS.contains(&port));
    let back = nat.inbound(&udp(SERVER, HOST, 53, port, b"answer")).unwrap();
    assert_eq!(back[14 + 16..14 + 20], GUEST_IP);
    assert_eq!(u16::from_be_bytes([back[36], back[37]]), 5000);
    // another sender, another port of the sender, a port nobody uses
    assert!(nat.inbound(&udp(DNS, HOST, 53, port, b"x")).is_none());
    assert!(nat.inbound(&udp(SERVER, HOST, 54, port, b"x")).is_none());
    assert!(nat.inbound(&udp(SERVER, HOST, 53, port + 1, b"x")).is_none());
}

#[test]
fn the_host_its_link_and_made_up_senders_are_barred() {
    let mut nat = Nat::default();
    for to in [HOST, [127, 0, 0, 1], [224, 0, 0, 1], [255; 4], [169, 254, 1, 1], [192, 168, 77, 9], [0; 4]] {
        assert!(sent(&mut nat, udp(GUEST_IP, to, 1, 2, b"")).is_none(), "{to:?}");
    }
    assert!(sent(&mut nat, udp([192, 168, 77, 3], SERVER, 1, 2, b"")).is_none());
    // fragments and lying lengths
    let mut p = udp(GUEST_IP, SERVER, 1, 2, b"abc");
    p[6] = 0x20;
    assert!(sent(&mut nat, p).is_none());
    let mut p = udp(GUEST_IP, SERVER, 1, 2, b"abc");
    p[3] = 200;
    assert!(sent(&mut nat, p).is_none());
    let frame = framed(udp(GUEST_IP, SERVER, 1, 2, b"abc"));
    for length in 0..frame.len() {
        assert!(matches!(nat.outbound(&frame[..length], HOST, DNS), Out::Nothing));
    }
    // a flood of flows stays within the ports
    for from in 0..2000 {
        let out = sent(&mut nat, udp(GUEST_IP, SERVER, from, 2, b"")).unwrap();
        assert!(PORTS.contains(&u16::from_be_bytes([out[20], out[21]])));
    }
}

#[test]
fn the_address_comes_by_dhcp() {
    let mut message = vec![0u8; 240];
    message[0] = 1;
    message[236..240].copy_from_slice(&[99, 130, 83, 99]);
    message.extend_from_slice(&[53, 1, 1, 255]);
    let mut nat = Nat::default();
    let Out::Reply(offer) = nat.outbound(&framed(udp([0; 4], [255; 4], 68, 67, &message)), HOST, DNS) else {
        panic!("no offer");
    };
    let reply = &offer[14 + 28..];
    assert_eq!(reply[16..20], GUEST_IP);
    assert!(reply.windows(6).any(|w| w == [6, 4, 10, 0, 2, 3]));
    // options that run past the end
    message.truncate(240);
    message.extend_from_slice(&[53, 200, 1]);
    assert!(matches!(nat.outbound(&framed(udp([0; 4], [255; 4], 68, 67, &message)), HOST, DNS), Out::Nothing));
}

const PEER: Ip = [10, 0, 2, 2];

/// An IPv4 packet with a TCP segment that has `flags`.
fn tcp(source: Ip, to: Ip, from_port: u16, to_port: u16, flags: u8) -> Vec<u8> {
    let mut p = vec![0x45, 0, 0, 40, 0, 0, 0, 0, 64, 6, 0, 0];
    p.extend_from_slice(&source);
    p.extend_from_slice(&to);
    p.extend_from_slice(&from_port.to_be_bytes());
    p.extend_from_slice(&to_port.to_be_bytes());
    p.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0x50, flags, 0x10, 0, 0, 0, 0, 0]);
    let check = sum(&[&source, &to, &[0, 6, 0, 20], &p[20..]]);
    p[36..38].copy_from_slice(&check.to_be_bytes());
    p
}

#[test]
fn connections_from_outside_reach_only_a_guest_that_listens() {
    let syn = tcp(PEER, HOST, 20, 3000, 0x02);
    assert!(Nat::default().inbound(&syn).is_none());
    let mut nat = Nat::listening();
    // no connection without a request for one, and none on low ports or the translator's own
    assert!(nat.inbound(&tcp(PEER, HOST, 20, 3000, 0x10)).is_none());
    assert!(nat.inbound(&tcp(PEER, HOST, 20, 80, 0x02)).is_none());
    assert!(nat.inbound(&tcp(PEER, HOST, 20, PORTS.start, 0x02)).is_none());
    let frame = nat.inbound(&syn).unwrap();
    assert_eq!(frame[14 + 16..14 + 20], HOST);
    // the answer keeps the port and leaves from the host
    let out = sent(&mut nat, tcp(HOST, PEER, 3000, 20, 0x12)).unwrap();
    assert_eq!((&out[12..16], u16::from_be_bytes([out[20], out[21]])), (&HOST[..], 3000));
    assert!(nat.inbound(&tcp(PEER, HOST, 20, 3000, 0x10)).is_some());
    // what the guest opens itself goes through the translator's ports as ever
    let out = sent(&mut nat, tcp(HOST, SERVER, 3000, 80, 0x02)).unwrap();
    assert!(PORTS.contains(&u16::from_be_bytes([out[20], out[21]])));
    // a flood of requests pushes out the half-open ones, not the open one
    for from in 1000..2000 {
        assert!(nat.inbound(&tcp(PEER, HOST, from, 3000, 0x02)).is_some());
    }
    assert!(nat.inbound(&tcp(PEER, HOST, 20, 3000, 0x10)).is_some());
    assert!(nat.inbound(&tcp(PEER, HOST, 1000, 3000, 0x10)).is_none());
    // after the guest's reset nothing more belongs to it
    sent(&mut nat, tcp(HOST, PEER, 3000, 20, 0x04)).unwrap();
    assert!(nat.inbound(&tcp(PEER, HOST, 20, 3000, 0x10)).is_none());
}
