//! The guest's disks: the copy-on-write overlay, the virtio queue with hostile rings, the PCI bus and the choice of
//! the files to boot.

#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/ahci.rs"]
pub mod ahci;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/ata.rs"]
pub mod ata;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/find.rs"]
mod find;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/guestmem.rs"]
pub mod guestmem;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/nat.rs"]
pub mod nat;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/netdev.rs"]
mod netdev;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/overlay.rs"]
pub mod overlay;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/pci.rs"]
pub mod pci;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/piix.rs"]
mod piix;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/queue.rs"]
pub mod queue;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/virtio.rs"]
mod virtio;

use guestmem::Mem;
use overlay::{Backing, Overlay};
use pci::Bus;

/// A disk whose sector `n` is filled with the byte `n`.
pub struct Numbered;

impl Backing for Numbered {
    fn read(&mut self, _disk: usize, sector: u64, out: &mut [u8]) -> bool {
        for (i, part) in out.chunks_mut(512).enumerate() {
            part.fill((sector + i as u64) as u8);
        }
        true
    }
}

#[test]
fn changes_stay_in_memory_and_are_bounded() {
    let mut o = Overlay::new(0, 21, 2 * overlay::CHUNK);
    let mut buf = [0u8; 4 * 512];
    assert!(o.write(&mut Numbered, 9, &[0xAA; 512]));
    assert!(o.read(&mut Numbered, 7, &mut buf));
    assert_eq!([buf[0], buf[512], buf[1024], buf[1536]], [7, 8, 0xAA, 10]);
    assert!(o.write(&mut Numbered, 20, &[1; 512]), "the short last piece");
    assert!(!o.write(&mut Numbered, 0, &[1; 512]), "no memory left");
    assert!(o.write(&mut Numbered, 10, &[2; 512]), "a kept piece is changed again");
    assert!(!o.write(&mut Numbered, 21, &[0; 512]));
    assert!(!o.read(&mut Numbered, u64::MAX, &mut buf));
    assert!(!o.read(&mut Numbered, 0, &mut buf[..100]));
}

/// Guest memory with a queue at page 1, and the bus with one disk of 64 sectors.
struct Machine {
    ram: Vec<u8>,
    bus: Bus,
}

const TABLE: usize = 0x1000;
const AVAILABLE: usize = TABLE + 128 * 16;
const USED: usize = 0x2000;
const PORTS: u16 = 0xC000;

impl Machine {
    fn new() -> Machine {
        let mut bus = Bus::new(&[64], 1 << 20, false);
        bus.write(PORTS + 8, 4, (TABLE >> 12) as u32);
        Machine { ram: vec![0; 0x10000], bus }
    }

    fn descriptor(&mut self, i: usize, address: u64, length: u32, flags: u16, next: u16) {
        let at = TABLE + i * 16;
        self.ram[at..at + 8].copy_from_slice(&address.to_le_bytes());
        self.ram[at + 8..at + 12].copy_from_slice(&length.to_le_bytes());
        self.ram[at + 12..at + 14].copy_from_slice(&flags.to_le_bytes());
        self.ram[at + 14..at + 16].copy_from_slice(&next.to_le_bytes());
    }

    /// Offers the chain at descriptor 0 once more, rings the bell; the interrupt lines that changed.
    fn ring(&mut self) -> Vec<(u8, bool)> {
        let index = u16::from_le_bytes([self.ram[AVAILABLE + 2], self.ram[AVAILABLE + 3]]);
        self.ram[AVAILABLE + 4 + usize::from(index % 128) * 2..][..2].fill(0);
        self.ram[AVAILABLE + 2..][..2].copy_from_slice(&(index + 1).to_le_bytes());
        self.bus.write(PORTS + 16, 2, 0);
        let mut lines = Vec::new();
        self.bus.serve(Mem::new(&mut self.ram), &mut Numbered, &mut NoLink, |line, level| lines.push((line, level)));
        lines
    }

    /// A request of `kind` for `sector` with one data buffer; its status.
    fn request(&mut self, kind: u32, sector: u64, data: u64, length: u32) -> u8 {
        self.ram[0x4000..0x4004].copy_from_slice(&kind.to_le_bytes());
        self.ram[0x4008..0x4010].copy_from_slice(&sector.to_le_bytes());
        self.ram[0x4100] = 0xFF;
        self.descriptor(0, 0x4000, 16, 1, 1);
        self.descriptor(1, data, length, if kind == 0 { 3 } else { 1 }, 2);
        self.descriptor(2, 0x4100, 1, 2, 0);
        self.ring();
        self.ram[0x4100]
    }
}

#[test]
fn the_disk_reads_writes_and_interrupts() {
    let mut m = Machine::new();
    assert_eq!((m.bus.read(PORTS + 20, 4), m.bus.read(PORTS + 12, 2)), (Some(64), Some(128)));
    assert_eq!(m.request(0, 5, 0x5000, 1024), 0);
    assert_eq!([m.ram[0x5000], m.ram[0x5200]], [5, 6]);
    assert_eq!(u32::from_le_bytes(m.ram[USED + 8..USED + 12].try_into().unwrap()), 1025);
    assert_eq!(m.bus.read(PORTS + 19, 1), Some(1), "the interrupt was waiting");
    assert_eq!(m.bus.read(PORTS + 19, 1), Some(0));
    m.ram[0x6000..0x6200].fill(0x77);
    assert_eq!(m.request(1, 5, 0x6000, 512), 0);
    assert_eq!(m.request(0, 5, 0x5000, 512), 0);
    assert_eq!(m.ram[0x5000], 0x77);
    assert_eq!(m.request(4, 0, 0x6000, 0), 0, "flush");
    assert_eq!(m.request(99, 0, 0x6000, 0), 2, "unknown");
}

#[test]
fn hostile_requests_fail_without_a_panic() {
    let mut m = Machine::new();
    assert_eq!(m.request(0, 64, 0x5000, 512), 1, "past the end");
    assert_eq!(m.request(0, u64::MAX, 0x5000, 512), 1);
    assert_eq!(m.request(0, 0, 0x5000, 100), 1, "not whole sectors");
    assert_eq!(m.request(0, 0, 0xFFFF_0000, 512), 0xFF, "outside memory: not even a status");
    assert_eq!(m.request(0, 0, u64::MAX, 512), 0xFF);
    assert_eq!(m.request(0, 0, 0x5000, u32::MAX), 0xFF);
    // a chain that loops, and a head outside the table
    m.descriptor(0, 0x4000, 16, 1, 0);
    m.ring();
    m.descriptor(0, 0x4000, 16, 1, 500);
    m.ring();
    // an indirect descriptor
    m.descriptor(0, 0x4000, 16, 4, 0);
    m.ring();
    // more waiting entries than the queue has: the device stops
    m.ram[AVAILABLE + 2..][..2].copy_from_slice(&5000u16.to_le_bytes());
    m.ring();
    assert_eq!(m.bus.read(PORTS + 18, 1).map(|s| s & 0x40), Some(0x40));
    // a reset clears that; a queue outside memory is not served
    m.bus.write(PORTS + 18, 1, 0);
    for page in [0, 15, u32::MAX] {
        m.bus.write(PORTS + 8, 4, page);
        m.ring();
    }
}

#[test]
fn large_writes_count_against_the_work_of_one_call() {
    let mut m = Machine::new();
    m.ram = vec![0; 5 << 20];
    m.ram[0x4000..0x4004].copy_from_slice(&1u32.to_le_bytes());
    m.descriptor(0, 0x4000, 16, 1, 1);
    m.descriptor(1, 0x10000, 4 << 20, 1, 2);
    m.descriptor(2, 0x4100, 1, 2, 0);
    // ten times the same request (head 0): two of 4 MiB are all that one call serves
    m.ram[AVAILABLE + 2..][..2].copy_from_slice(&10u16.to_le_bytes());
    m.bus.write(PORTS + 16, 2, 0);
    let used = |m: &Machine| u16::from_le_bytes([m.ram[USED + 2], m.ram[USED + 3]]);
    m.bus.serve(Mem::new(&mut m.ram), &mut Numbered, &mut NoLink, |_, _| {});
    assert_eq!(used(&m), 2);
    m.bus.serve(Mem::new(&mut m.ram), &mut Numbered, &mut NoLink, |_, _| {});
    assert_eq!(used(&m), 4, "the rest follows");
}

#[test]
fn the_bus_shows_a_bridge_and_the_disks() {
    let mut bus = Bus::new(&[64, 64], 1 << 20, false);
    let config = |bus: &mut Bus, device: u32, register: u32| {
        bus.write(0xCF8, 4, 0x8000_0000 | device << 11 | register);
        bus.read(0xCFC, 4).unwrap()
    };
    assert_eq!(config(&mut bus, 0, 8) >> 16, 0x0600);
    assert_eq!(config(&mut bus, 1, 0), 0x1001_1AF4);
    assert_eq!(config(&mut bus, 2, 0x3C) & 0xFF, u32::from(pci::LINES[1]));
    assert_eq!(config(&mut bus, 3, 0), u32::MAX);
    assert_eq!(config(&mut bus, 1, 0x10), 0xC001);
    bus.write(0xCFC, 4, u32::MAX);
    assert_eq!(config(&mut bus, 1, 0x10), 0xFFC1, "64 ports");
    bus.write(0xCFC, 4, 0xD000);
    assert!(bus.read(0xD014, 4).is_some());
    assert_eq!(bus.read(0xC000, 1), None);
}

#[test]
fn the_newest_kernel_with_its_ram_disk_is_chosen() {
    let debian = ["config-6.1.0-9", "initrd.img-6.1.0-9", "initrd.img-6.1.0-10", "vmlinuz-6.1.0-9", "vmlinuz-6.1.0-10"];
    assert_eq!(find::choose(&debian), Some(("vmlinuz-6.1.0-10", Some("initrd.img-6.1.0-10"))));
    let fedora = ["vmlinuz-0-rescue-abc", "initramfs-0-rescue-abc.img", "vmlinuz-6.5.6", "initramfs-6.5.6.img"];
    assert_eq!(find::choose(&fedora), Some(("vmlinuz-6.5.6", Some("initramfs-6.5.6.img"))));
    assert_eq!(find::choose(&["vmlinuz-linux", "initramfs-linux.img"]).unwrap().1, Some("initramfs-linux.img"));
    assert_eq!(find::choose(&["vmlinuz-virt", "initramfs-virt"]).unwrap().1, Some("initramfs-virt"));
    assert_eq!(find::choose(&["vmlinuz", "vmlinuz.old", "System.map"]), Some(("vmlinuz", None)));
    assert_eq!(find::choose(&["grub", "vm", "vmlinu\u{e9}"]), None);
    let fstab = "# /\nUUID=1 /home btrfs subvol=@home 0 0\nUUID=1 / btrfs rw,subvol=@,noatime 0 0\n";
    assert_eq!(find::root_flags(fstab).as_deref(), Some("rootflags=subvol=@"));
    assert_eq!(find::root_flags("UUID=1 / btrfs subvol=a;b 0 0\nUUID=2 / ext4 defaults 0 1"), None);
}

pub struct NoLink;

impl netdev::Link for NoLink {
    fn host(&mut self) -> Option<(nat::Ip, nat::Ip)> {
        None
    }

    fn send(&mut self, _packet: &[u8]) {}

    fn receive(&mut self) -> Option<Vec<u8>> {
        None
    }
}
