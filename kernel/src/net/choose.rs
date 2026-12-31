//! Which card the network runs on when the PC has more than one: the first in DerpOS's order that has a link, and
//! without any link simply the first. The order is a Linux driver's card, DerpOS's own PCI drivers, USB. The cards
//! that are not in use are kept: a link may come up late (negotiation takes seconds) or go away, so the choice is
//! made again when the network is used.

use super::*;
use core::sync::atomic::Ordering;

/// Below it the cards of Linux drivers found at boot, from it on DerpOS's own PCI drivers.
const PCI_RANK: u8 = 16;
const USB_RANK: u8 = 200;
/// A Linux driver's USB adapter that appears after the USB controllers are up.
#[cfg(feature = "linux-drivers")]
const LATE_RANK: u8 = 201;

pub(super) struct Card {
    /// The place in the order, lower first.
    rank: u8,
    nic: Nic,
    /// It announces received frames with an interrupt.
    interrupt: bool,
}

impl Card {
    /// A card that was just started: takes over what its driver said about the interrupt.
    fn started(rank: u8, nic: Nic) -> Card {
        Card { rank, nic, interrupt: INTERRUPT.swap(false, Ordering::Relaxed) }
    }
}

pub fn init() {
    let mut cards: Vec<Card> = Vec::new();
    // a Linux driver goes first: it takes the card DerpOS's own driver would take
    #[cfg(feature = "linux-drivers")]
    cards.extend(linux_cards(0));
    if !cards.iter_mut().any(|c| c.nic.link_up()) {
        start_pci(&mut cards);
    }
    if !cards.is_empty() {
        use_cards(&mut NET.lock(), cards);
    }
}

/// Starts DerpOS's own drivers, one card after the other until one has a link.
fn start_pci(cards: &mut Vec<Card>) {
    // the only card there can be before these
    #[cfg(feature = "linux-drivers")]
    let linux = !cards.is_empty();
    let mut found = Vec::new();
    pci::for_each(|f| {
        // Intel 82540EM, 82545EM, 82574L (e1000e) and 82576 (igb), Realtek RTL8139, and virtio network cards
        let id = f.read(0);
        if matches!(id, 0x100E_8086 | 0x100F_8086 | 0x10D3_8086 | 0x10C9_8086)
            || is_igc(id)
            || super::rtl8139::Rtl8139::matches(id)
            || crate::virtio::Net::matches(f)
        {
            found.push(f);
        }
    });
    for f in found {
        // never two drivers on one card: what a Linux driver touched is its own
        #[cfg(feature = "linux-drivers")]
        if linux && crate::lx::net::claimed(f) {
            continue;
        }
        let nic = if crate::virtio::Net::matches(f) {
            crate::virtio::Net::start(f).map(Nic::Virtio)
        } else if super::rtl8139::Rtl8139::matches(f.read(0)) {
            // BAR 1 is the memory one (BAR 0 holds the same registers as I/O ports)
            let base = (f.read(0x14) & !0xF) as usize;
            if f.read(0x14) & 1 != 0 || base == 0 {
                continue;
            }
            f.write(4, f.read(4) & 0xFFFF | 6);
            super::rtl8139::Rtl8139::start(crate::phys::phys_to_virt(base as u64) as usize).map(Nic::Realtek)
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
            E1000::start(crate::phys::phys_to_virt(base as u64) as usize, model).map(|nic| {
                nic.interrupt(f);
                Nic::Intel(nic)
            })
        };
        let Some(nic) = nic else {
            println!("net: the network card could not be started");
            continue;
        };
        // behind every card of a Linux driver
        let mut card = Card::started(PCI_RANK + cards.len().min(100) as u8, nic);
        let linked = card.nic.link_up();
        cards.push(card);
        if linked {
            break;
        }
    }
}

/// Intel I225 (15F2 LM, 15F3 V, 3100 IT, 0D9F IT) and I226 (125B LM, 125C V, 125D IT), the Linux driver `igc`.
fn is_igc(id: u32) -> bool {
    id & 0xFFFF == 0x8086 && matches!(id >> 16, 0x15F2 | 0x15F3 | 0x3100 | 0x0D9F | 0x125B | 0x125C | 0x125D)
}

/// The network starts on the first of `cards` with a link, else on the first; the others are kept.
fn use_cards(slot: &mut Option<Net>, mut cards: Vec<Card>) {
    let at = cards.iter_mut().position(|c| c.nic.link_up()).unwrap_or(0);
    let Card { rank, nic, interrupt } = cards.remove(at);
    set_interrupt(interrupt);
    let net = slot.insert(Net {
        nic,
        rank,
        interrupt,
        spares: cards,
        retry: false,
        ip: [10, 0, 2, 15],
        mask: [255, 255, 255, 0],
        gateway: [10, 0, 2, 2],
        arp: Vec::new(),
        replies: Vec::new(),
        pings: Vec::new(),
        next_id: 1,
        dns: [10, 0, 2, 3],
        dhcp: false,
        udp: Vec::new(),
        conns: Vec::new(),
        listeners: Vec::new(),
        next_socket: 1,
    });
    net.dhcp();
}

impl Net {
    /// Has the card in use, or one that waits, a link?
    pub(super) fn any_link(&mut self) -> bool {
        self.nic.link_up() || self.spares.iter_mut().any(|c| c.nic.link_up())
    }

    /// Looks again which card to use, and asks for an address if the card changes or if the one in use got its
    /// link only after DHCP had given up. An open connection holds the card. True if a new address arrived.
    pub(super) fn reselect(&mut self) -> bool {
        // one card that has its answer: nothing to do, and nothing is asked of the hardware
        if self.spares.is_empty() && !self.retry {
            return false;
        }
        // an open connection holds the card, unless that is unplugged and the connection dead with it
        if self.conns.iter().any(|c| c.state != 0) && !self.nic.gone() {
            return false;
        }
        let linked = self.nic.link_up();
        let mut best: Option<(u8, usize)> = None;
        for (i, card) in self.spares.iter_mut().enumerate() {
            let better = (!linked || card.rank < self.rank) && best.is_none_or(|(rank, _)| card.rank < rank);
            if better && card.nic.link_up() {
                best = Some((card.rank, i));
            }
        }
        let Some((_, i)) = best else {
            return self.retry && linked && self.dhcp();
        };
        let spare = &mut self.spares[i];
        core::mem::swap(&mut self.nic, &mut spare.nic);
        core::mem::swap(&mut self.rank, &mut spare.rank);
        core::mem::swap(&mut self.interrupt, &mut spare.interrupt);
        set_interrupt(self.interrupt);
        // another card, perhaps another network: nothing learned on the old one holds
        (self.ip, self.mask, self.gateway, self.dns) =
            ([10, 0, 2, 15], [255, 255, 255, 0], [10, 0, 2, 2], [10, 0, 2, 3]);
        self.dhcp = false;
        self.arp.clear();
        println!("net: now on {} {}", self.nic.name(), mac_text(self.nic.mac()));
        self.dhcp()
    }
}

fn mac_text(m: Mac) -> alloc::string::String {
    alloc::format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
}

/// A USB Ethernet adapter was found: the network card if there is none yet or the one in use has no link.
pub fn attach_usb(card: crate::usb::EthernetCard) {
    let mac = card.mac;
    let card = Card { rank: USB_RANK, nic: Nic::Usb(card), interrupt: false };
    let mut slot = NET.lock();
    let Some(net) = slot.as_mut() else {
        println!("usb-ethernet: {}", mac_text(mac));
        use_cards(&mut slot, alloc::vec![card]);
        return;
    };
    println!("usb-ethernet: {} found", mac_text(mac));
    // adapters that were pulled are forgotten
    net.spares.retain_mut(|c| !matches!(c.nic, Nic::Usb(_)) || c.nic.link_up());
    net.spares.push(card);
    net.reselect();
}

/// The cards the Linux drivers have that are new since the last call, ranked from `rank` on.
#[cfg(feature = "linux-drivers")]
fn linux_cards(rank: u8) -> Vec<Card> {
    let started = crate::lx::net::start();
    // said once for all of them: whether a driver of theirs uses an interrupt (one without is then looked at
    // only as often as the fallback of the wait)
    let interrupt = INTERRUPT.swap(false, Ordering::Relaxed);
    let ranked = (rank..).zip(started);
    ranked.map(|(rank, card)| Card { rank, nic: Nic::Linux(card), interrupt }).collect()
}

/// After the USB controllers are up: Linux drivers for USB adapters, if no card has a link so far.
#[cfg(feature = "linux-drivers")]
pub fn init_late() {
    if NET.lock().as_mut().is_some_and(Net::any_link) {
        return;
    }
    add_late();
}

/// A USB device of the Linux drivers came or went (hot plug): the layer lets the gone ones go and takes the new ones.
#[cfg(feature = "linux-drivers")]
pub fn usb_changed() {
    add_late();
}

#[cfg(feature = "linux-drivers")]
fn add_late() {
    let in_use = INTERRUPT.swap(false, Ordering::Relaxed);
    let cards = linux_cards(LATE_RANK);
    set_interrupt(in_use);
    let mut slot = NET.lock();
    match slot.as_mut() {
        Some(net) => {
            net.spares.retain_mut(|c| !c.nic.gone());
            net.spares.extend(cards);
            net.reselect();
        }
        None if !cards.is_empty() => use_cards(&mut slot, cards),
        None => {}
    }
}

#[cfg(not(feature = "linux-drivers"))]
pub fn init_late() {}
