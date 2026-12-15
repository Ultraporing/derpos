//! Public network entry points: init, status, ping and DNS.

use super::*;

pub fn init() {
    // a Linux driver goes first: it takes the card DerpOS's own driver would take
    #[cfg(feature = "linux-drivers")]
    if let Some(card) = crate::lx::net::start() {
        use_card(Nic::Linux(card));
        return;
    }
    let mut cards = Vec::new();
    pci::for_each(|f| {
        // Intel 82540EM, 82545EM, 82574L (e1000e) and 82576 (igb), Realtek RTL8139, and virtio network cards
        let id = f.read(0);
        if matches!(id, 0x100E_8086 | 0x100F_8086 | 0x10D3_8086 | 0x10C9_8086)
            || is_igc(id)
            || super::rtl8139::Rtl8139::matches(id)
            || crate::virtio::Net::matches(f)
        {
            cards.push(f);
        }
    });
    for f in cards {
        let nic = if crate::virtio::Net::matches(f) {
            crate::virtio::Net::start(f).map(Nic::Virtio)
        } else if super::rtl8139::Rtl8139::matches(f.read(0)) {
            // BAR 1 is the memory one (BAR 0 holds the same registers as I/O ports)
            let base = (f.read(0x14) & !0xF) as usize;
            if f.read(0x14) & 1 != 0 || base == 0 {
                continue;
            }
            f.write(4, f.read(4) & 0xFFFF | 6);
            super::rtl8139::Rtl8139::start(base).map(Nic::Realtek)
        } else {
            let base = (f.read(0x10) & !0xF) as usize;
            if base == 0 {
                continue;
            }
            f.write(4, f.read(4) & 0xFFFF | 6); // memory space and bus master
            let model = match f.read(0) {
                0x10D3_8086 => "e1000e",
                0x10C9_8086 => "igb",
                id if is_igc(id) => "igc",
                _ => "e1000",
            };
            E1000::start(base, model).map(|nic| {
                nic.interrupt(f);
                Nic::Intel(nic)
            })
        };
        match nic {
            Some(nic) => {
                use_card(nic);
                return;
            }
            None => println!("net: the network card could not be started"),
        }
    }
}

/// Intel I225 (15F2 LM, 15F3 V, 3100 IT, 0D9F IT) and I226 (125B LM, 125C V, 125D IT), the Linux driver `igc`.
fn is_igc(id: u32) -> bool {
    id & 0xFFFF == 0x8086 && matches!(id >> 16, 0x15F2 | 0x15F3 | 0x3100 | 0x0D9F | 0x125B | 0x125C | 0x125D)
}

fn use_card(nic: Nic) {
    *NET.lock() = Some(Net {
        nic,
        ip: [10, 0, 2, 15],
        mask: [255, 255, 255, 0],
        gateway: [10, 0, 2, 2],
        arp: Vec::new(),
        replies: Vec::new(),
        next_id: 1,
        dns: [10, 0, 2, 3],
        dhcp: false,
        udp: Vec::new(),
        conns: Vec::new(),
        next_socket: 1,
    });
    if let Some(net) = NET.lock().as_mut() {
        net.dhcp();
    }
}

/// A USB Ethernet adapter was found: it becomes the network card if there is none yet.
pub fn attach_usb(card: crate::usb::EthernetCard) {
    if NET.lock().is_some() {
        println!("usb-ethernet: {} found, the network card in use stays", ip_mac(card.mac));
        return;
    }
    println!("usb-ethernet: {}", ip_mac(card.mac));
    use_card(Nic::Usb(card));
}

fn ip_mac(m: Mac) -> String {
    alloc::format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
}

/// Is there a network card?
pub fn present() -> bool {
    NET.lock().is_some()
}

/// Is there a network card with a link?
pub fn link_up() -> bool {
    NET.lock().as_mut().is_some_and(|net| net.nic.link_up())
}

pub fn ip_text(ip: Ip) -> String {
    let mut s = String::new();
    let _ = write!(s, "{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
    s
}

pub fn parse_ip(text: &str) -> Option<Ip> {
    let mut parts = text.split('.');
    let mut ip = [0u8; 4];
    for byte in &mut ip {
        *byte = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(ip)
}

/// A line about the network card, or None without one.
pub fn status() -> Option<String> {
    let mut net = NET.lock();
    let net = net.as_mut()?;
    let m = net.nic.mac();
    Some(alloc::format!(
        "{} {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}, link {}, address {} ({}), gateway {}, DNS {}",
        net.nic.name(),
        m[0],
        m[1],
        m[2],
        m[3],
        m[4],
        m[5],
        if net.nic.link_up() { "up" } else { "down" },
        ip_text(net.ip),
        if net.dhcp { "DHCP" } else { "static" },
        ip_text(net.gateway),
        ip_text(net.dns)
    ))
}

/// Sends one echo request and waits for the answer. Returns the round trip time in microseconds.
pub fn ping(destination: Ip, sequence: u16) -> Result<u64, &'static str> {
    let mut guard = NET.lock();
    let net = guard.as_mut().ok_or("no network card")?;
    let mac = net.resolve(destination).ok_or("no answer to the address request")?;
    let id = net.next_id;
    net.next_id = net.next_id.wrapping_add(1);
    let mut echo = alloc::vec![8, 0, 0, 0];
    echo.extend_from_slice(&id.to_be_bytes());
    echo.extend_from_slice(&sequence.to_be_bytes());
    echo.extend_from_slice(b"DerpOS ping data");
    let sum = checksum(&echo);
    echo[2..4].copy_from_slice(&sum.to_be_bytes());
    net.replies.clear();
    let mut seen = arrivals();
    let start = cpu::rdtsc();
    if !net.ipv4(mac, destination, 1, &echo) {
        return Err("could not send");
    }
    let end = cpu::Deadline::after_ms(2000);
    while !end.expired() {
        net.poll();
        if net.replies.iter().any(|r| r.0 == id && r.1 == sequence && r.2 == destination) {
            let elapsed = cpu::rdtsc().wrapping_sub(start) as u128;
            return Ok((elapsed * 1_000_000 / u128::from(cpu::tsc_per_second().max(1))) as u64);
        }
        pause(seen);
        seen = arrivals();
    }
    Err("timed out")
}

/// Asks the DHCP server again.
pub fn renew() -> bool {
    NET.lock().as_mut().is_some_and(|net| net.dhcp())
}

/// An address for a name: a dotted number as it is, or an A record from the DNS server.
pub fn resolve(name: &str) -> Result<Ip, &'static str> {
    if let Some(ip) = parse_ip(name) {
        return Ok(ip);
    }
    let valid = !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|l| {
            (1..=63).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        });
    if !valid {
        return Err("not an address or a valid name");
    }
    let (server, mac) = {
        let mut guard = NET.lock();
        let net = guard.as_mut().ok_or("no network card")?;
        let server = net.dns;
        (server, net.resolve(server).ok_or("no answer from the network (DNS server not reachable)")?)
    };
    for _ in 0..2 {
        let port = super::udp::source_port();
        let id = u16::from_le_bytes(crate::rng::bytes::<2>()); // random: a forged answer must guess it
        let mut query = Vec::new();
        query.extend_from_slice(&id.to_be_bytes());
        query.extend_from_slice(&[1, 0, 0, 1, 0, 0, 0, 0, 0, 0]); // ask recursively, one question
        for label in name.split('.') {
            query.push(label.len() as u8);
            query.extend_from_slice(label.as_bytes());
        }
        query.extend_from_slice(&[0, 0, 1, 0, 1]); // type A, class IN
        if let Some(net) = NET.lock().as_mut() {
            net.udp_send(mac, server, port, 53, &query);
        }
        let Some((_, answer)) = super::udp::wait_for(port, 2000, |from, from_port, d| {
            *from == server && from_port == 53 && d.len() >= 12 && d[0..2] == id.to_be_bytes()
        }) else {
            continue;
        };
        if answer[2] & 0x80 == 0 || answer[3] & 15 != 0 {
            return Err("the name does not exist");
        }
        let (questions, answers) =
            (u16::from_be_bytes([answer[4], answer[5]]), u16::from_be_bytes([answer[6], answer[7]]));
        let mut at = 12;
        for _ in 0..questions {
            at = skip_name(&answer, at).ok_or("damaged DNS answer")? + 4;
        }
        for _ in 0..answers {
            at = skip_name(&answer, at).ok_or("damaged DNS answer")?;
            let record = answer.get(at..at + 10).ok_or("damaged DNS answer")?;
            let (kind, class, length) = (
                u16::from_be_bytes([record[0], record[1]]),
                u16::from_be_bytes([record[2], record[3]]),
                u16::from_be_bytes([record[8], record[9]]) as usize,
            );
            let data = answer.get(at + 10..at + 10 + length).ok_or("damaged DNS answer")?;
            if kind == 1 && class == 1 && length == 4 {
                return Ok(data.try_into().unwrap());
            }
            at += 10 + length;
        }
        return Err("the name has no address");
    }
    Err("no answer from the DNS server")
}

/// After the USB controllers are up: a Linux driver for a USB adapter takes the card if there is none yet.
#[cfg(feature = "linux-drivers")]
pub fn init_late() {
    if NET.lock().is_none() {
        if let Some(card) = crate::lx::net::start() {
            use_card(Nic::Linux(card));
        }
    }
}

#[cfg(not(feature = "linux-drivers"))]
pub fn init_late() {}
