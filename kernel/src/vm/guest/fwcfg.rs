//! QEMU's firmware configuration device (ports 0x510 and 0x511, without its DMA interface): what OVMF asks the machine
//! about itself, among it the memory and the ACPI tables. Read only, except for the one file through which the
//! firmware says where its picture lies (`etc/ramfb`, only with a screen). Uses nothing of the kernel, so `derptool`
//! tests it.

use super::acpi;
use super::screen::RAMFB_CONFIG;
use alloc::vec::Vec;

const SIGNATURE: u16 = 0x00;
const ID: u16 = 0x01;
const CPUS: u16 = 0x05;
const MAX_CPUS: u16 = 0x0F;
const DIRECTORY: u16 = 0x19;
/// The key of the first named file.
const FIRST_FILE: u16 = 0x20;
const RAMFB: &str = "etc/ramfb";

#[derive(Default)]
pub struct FwCfg {
    items: Vec<(u16, Vec<u8>)>,
    selected: u16,
    at: usize,
    /// The key of the file the guest may write.
    writable: Option<u16>,
}

impl FwCfg {
    /// For a machine with `memory` bytes of RAM and PCI devices that use `interrupts` (device, line); with `screen`
    /// the firmware may set up a picture. It has `cpus` processors.
    pub fn new(memory: u64, interrupts: &[(u8, u8)], screen: bool, cpus: u8) -> FwCfg {
        let e820 = [&0u64.to_le_bytes()[..], &memory.to_le_bytes(), &1u32.to_le_bytes()].concat();
        // OVMF on this chipset places PCI devices from 2 GiB or the end of a larger RAM on
        let tables = acpi::linked(interrupts, memory.clamp(0x8000_0000, 0xC000_0000) as u32, cpus);
        let mut files: Vec<(&str, Vec<u8>)> = Vec::from([
            ("etc/acpi/rsdp", tables.root),
            ("etc/acpi/tables", tables.tables),
            ("etc/e820", e820),
            ("etc/table-loader", tables.loader),
        ]);
        if screen {
            files.push((RAMFB, Vec::from([0; RAMFB_CONFIG])));
        }
        let mut directory = (files.len() as u32).to_be_bytes().to_vec();
        let mut items = Vec::new();
        let mut writable = None;
        for (key, (name, data)) in (FIRST_FILE..).zip(files) {
            directory.extend_from_slice(&(data.len() as u32).to_be_bytes());
            directory.extend_from_slice(&key.to_be_bytes());
            directory.extend_from_slice(&[0, 0]);
            let mut field = [0; 56];
            field[..name.len()].copy_from_slice(name.as_bytes());
            directory.extend_from_slice(&field);
            if name == RAMFB {
                writable = Some(key);
            }
            items.push((key, data));
        }
        items.extend([
            (SIGNATURE, b"QEMU".to_vec()),
            (ID, 1u32.to_le_bytes().to_vec()), // the port interface only
            (CPUS, u16::from(cpus).to_le_bytes().to_vec()),
            (MAX_CPUS, u16::from(cpus).to_le_bytes().to_vec()),
            (DIRECTORY, directory),
        ]);
        FwCfg { items, selected: 0, at: 0, writable }
    }

    /// The machine was reset: nothing is selected, and what the guest wrote is gone.
    pub fn reset(&mut self) {
        (self.selected, self.at) = (0, 0);
        let writable = self.writable;
        self.items.iter_mut().filter(|i| Some(i.0) == writable).for_each(|i| i.1.fill(0));
    }

    pub fn select(&mut self, key: u16) {
        (self.selected, self.at) = (key, 0);
    }

    /// The next byte of the selected item; zeros past its end and for unknown items.
    pub fn read(&mut self) -> u8 {
        let item = self.items.iter().find(|i| i.0 == self.selected);
        let byte = item.and_then(|(_, data)| data.get(self.at)).copied().unwrap_or(0);
        self.at = self.at.saturating_add(1);
        byte
    }

    /// A byte written to the selected item. Only the picture's configuration takes it; once it is complete, it is
    /// returned.
    pub fn write(&mut self, byte: u8) -> Option<&[u8]> {
        if self.writable != Some(self.selected) {
            return None;
        }
        let selected = self.selected;
        let (_, data) = self.items.iter_mut().find(|i| i.0 == selected)?;
        *data.get_mut(self.at)? = byte;
        self.at += 1;
        (self.at == data.len()).then_some(data.as_slice())
    }
}
