//! The guest's AHCI controller: its PCI device, register reads and writes, ATA commands and hostile command lists.

use super::guestdisk::ahci::Ahci;
use super::guestdisk::ata::{self, Command};
use super::guestdisk::guestmem::Mem;
use super::guestdisk::overlay::Overlay;
use super::guestdisk::pci::{self, Bus};
use super::guestdisk::{NoLink, Numbered};

const LIST: usize = 0x1000;
const RECEIVED: usize = 0x2000;
const TABLE: usize = 0x3000;
const DATA: usize = 0x4000;
/// Port 0's registers.
const PORT: u16 = 0x100;

struct Machine {
    ram: Vec<u8>,
    ahci: Ahci,
}

impl Machine {
    fn new() -> Machine {
        let mut m = Machine { ram: vec![0; 0x20000], ahci: Ahci::new(vec![Overlay::new(0, 1000, 1 << 20)]) };
        m.set(0x04, 1 << 31 | 2);
        for (register, value) in [(0x00, LIST), (0x08, RECEIVED)] {
            m.set(PORT + register, value as u32);
        }
        m.set(PORT + 0x14, u32::MAX);
        m.set(PORT + 0x18, 0x11); // start, FIS receive
        m.set(PORT + 0x10, u32::MAX);
        m
    }

    fn set(&mut self, offset: u16, value: u32) {
        self.ahci.write(offset, value, Mem::new(&mut self.ram));
    }

    /// Issues `command` in slot 0 with one buffer of `length` bytes at `buffer`; the task file afterwards.
    fn command(&mut self, command: u8, sector: u64, count: u16, buffer: u64, length: u32) -> u32 {
        let fis = &mut self.ram[TABLE..TABLE + 20];
        fis.fill(0);
        (fis[0], fis[1], fis[2], fis[7]) = (0x27, 0x80, command, 0x40);
        let lba = sector.to_le_bytes();
        fis[4..7].copy_from_slice(&lba[..3]);
        fis[8..11].copy_from_slice(&lba[3..6]);
        fis[12..14].copy_from_slice(&count.to_le_bytes());
        self.ram[LIST..LIST + 4].copy_from_slice(&(5u32 | 1 << 16).to_le_bytes());
        self.ram[LIST + 8..LIST + 16].copy_from_slice(&(TABLE as u64).to_le_bytes());
        self.ram[TABLE + 0x80..TABLE + 0x88].copy_from_slice(&buffer.to_le_bytes());
        self.ram[TABLE + 0x8C..TABLE + 0x90].copy_from_slice(&length.wrapping_sub(1).to_le_bytes());
        self.set(PORT + 0x38, 1);
        self.ahci.serve(Mem::new(&mut self.ram), &mut Numbered);
        self.ahci.read(PORT + 0x20)
    }

    /// The driver's recovery: stop, clear, start.
    fn restart(&mut self) {
        self.set(PORT + 0x18, 0x10);
        self.set(PORT + 0x10, u32::MAX);
        self.set(PORT + 0x18, 0x11);
    }
}

#[test]
fn commands_read_write_and_identify() {
    let mut m = Machine::new();
    assert!(!m.ahci.line());
    assert_eq!(m.command(0x25, 5, 2, DATA as u64, 1024), 0x50);
    assert_eq!([m.ram[DATA], m.ram[DATA + 512]], [5, 6]);
    assert_eq!(u32::from_le_bytes(m.ram[LIST + 4..LIST + 8].try_into().unwrap()), 1024);
    assert_eq!((m.ahci.read(PORT + 0x38), m.ram[RECEIVED + 0x40], m.ahci.line()), (0, 0x34, true));
    m.set(PORT + 0x10, u32::MAX);
    assert!(!m.ahci.line());
    m.ram[DATA..DATA + 512].fill(0xAB);
    assert_eq!(m.command(0x35, 7, 1, DATA as u64, 512), 0x50);
    assert_eq!(m.command(0xC8, 7, 1, DATA as u64 + 0x1002, 512), 0x50);
    assert_eq!(m.ram[DATA + 0x1002], 0xAB);
    assert_eq!(m.command(0xEC, 0, 0, DATA as u64, 512), 0x50);
    let word = |m: &Machine, at: usize| u16::from_le_bytes([m.ram[DATA + 2 * at], m.ram[DATA + 2 * at + 1]]);
    assert_eq!((word(&m, 60), word(&m, 100), m.ram[RECEIVED + 0x20]), (1000, 1000, 0x5F));
    assert_eq!(m.ram[DATA..DATA + 512].iter().fold(0u8, |s, &b| s.wrapping_add(b)), 0);
}

#[test]
fn hostile_commands_fail_without_a_panic() {
    let mut m = Machine::new();
    for (command, sector, count, buffer, length) in [
        (0x25, 1000, 1, DATA as u64, 512),     // past the end
        (0x25, u64::MAX, 0, DATA as u64, 512), // 65536 sectors there
        (0x25, 0, 2, DATA as u64, 512),        // the buffers end too early
        (0x25, 0, 1, 0x1_FFFF, 512),           // outside memory
        (0x35, 0, 1, u64::MAX, 512),           //
        (0x60, 0, 1, DATA as u64, 512),        // no command queueing
    ] {
        assert_eq!(m.command(command, sector, count, buffer, length) & 1, 1, "{command:#x} {sector} {count}");
        assert_eq!(m.ahci.read(PORT + 0x38), 1, "it stays until the port is stopped");
        assert_ne!(m.ahci.read(PORT + 0x10) & 1 << 30, 0);
        m.restart();
    }
    // structures outside memory, and registers that are not there
    for register in [0x00, 0x04, 0x08, 0x0C] {
        m.set(PORT + register, u32::MAX);
    }
    m.set(PORT + 0x38, u32::MAX);
    m.ahci.serve(Mem::new(&mut m.ram), &mut Numbered);
    assert_eq!(m.ahci.read(PORT + 0x20) & 1, 1);
    m.set(0xFFC, 1);
    m.set(0x180, 1);
    assert_eq!((m.ahci.read(0xFFC), m.ahci.read(0x180)), (0, 0));
    m.set(0x04, 1);
    assert_eq!((m.ahci.read(PORT), m.ahci.read(0x04)), (0, 1 << 31));
}

#[test]
fn a_read_of_28_bits_and_without_lba_mode() {
    let mut fis = [0u8; 20];
    (fis[2], fis[4], fis[7]) = (0xC8, 9, 0x40);
    assert_eq!(ata::decode(&fis, 1000), Command::Read { sector: 9, count: 256 });
    fis[7] = 0;
    assert_eq!(ata::decode(&fis, 1000), Command::Abort);
}

#[test]
fn the_controller_is_a_pci_device_with_registers_in_memory() {
    let mut bus = Bus::with_south_bridge(&[64, 64], 1 << 20, true);
    let config = |bus: &mut Bus, device: u32, register: u32| {
        bus.write(0xCF8, 4, 0x8000_0000 | device << 11 | register);
        bus.read(0xCFC, 4).unwrap()
    };
    assert_eq!((config(&mut bus, 2, 0), config(&mut bus, 2, 8) >> 8), (0x2922_8086, 0x01_0601));
    assert_eq!((config(&mut bus, 3, 0), config(&mut bus, 4, 0)), (0x1000_1AF4, u32::MAX));
    assert_eq!(config(&mut bus, 2, 0x3C) & 0xFF, u32::from(pci::LINES[0]));
    bus.write(0xCFC, 4, 0); // (register 0x3C was selected: the line may be changed)
    config(&mut bus, 2, 0x24);
    bus.write(0xCFC, 4, u32::MAX);
    assert_eq!(config(&mut bus, 2, 0x24), 0xFFFF_F000);
    bus.write(0xCFC, 4, 0x8000_0000);
    assert!(!bus.decodes(0x8000_0000), "not switched on");
    config(&mut bus, 2, 4);
    bus.write(0xCFC, 4, 6);
    assert!(bus.decodes(0x8000_0FFC) && !bus.decodes(0x8000_1000) && !bus.decodes(0x7FFF_FFFC));
    assert_eq!(bus.memory_read(0x8000_000C), 3);
    let mut ram = vec![0; 0x1000];
    bus.serve(Mem::new(&mut ram), &mut Numbered, &mut NoLink, |_, _| {});
}
