//! PCI configuration space through ports 0xCF8/0xCFC.

use crate::println;
use crate::sync::Lock;
use core::arch::asm;

static PORTS: Lock<()> = Lock::new(());

fn outl(port: u16, value: u32) {
    unsafe { asm!("out dx, eax", in("dx") port, in("eax") value, options(nostack)) }
}

fn inl(port: u16) -> u32 {
    let value: u32;
    unsafe { asm!("in eax, dx", out("eax") value, in("dx") port, options(nostack)) }
    value
}

#[derive(Clone, Copy)]
pub struct Function(u32);

impl Function {
    /// The function at a fixed place, which need not be there (it then reads all ones).
    pub const fn at(bus: u32, device: u32, function: u32) -> Function {
        Function(0x8000_0000 | bus << 16 | device << 11 | function << 8)
    }

    pub fn read(self, reg: u32) -> u32 {
        let _ports = PORTS.lock();
        outl(0xCF8, self.0 | (reg & 0xFC));
        inl(0xCFC)
    }

    pub fn write(self, reg: u32, value: u32) {
        let _ports = PORTS.lock();
        outl(0xCF8, self.0 | (reg & 0xFC));
        outl(0xCFC, value);
    }

    /// bus, device, function
    pub fn location(self) -> (u32, u32, u32) {
        (self.0 >> 16 & 0xFF, self.0 >> 11 & 31, self.0 >> 8 & 7)
    }

    /// class, subclass and programming interface
    pub fn class(self) -> u32 {
        self.read(8) >> 8
    }

    /// The name modules list in their device tables, as Linux writes it:
    /// `pci:v00008086d0000100Esv00001AF4sd00001100bc02sc00i00`.
    pub fn modalias(self) -> alloc::string::String {
        let (id, sub, class) = (self.read(0), self.read(0x2C), self.class());
        alloc::format!(
            "pci:v{:08X}d{:08X}sv{:08X}sd{:08X}bc{:02X}sc{:02X}i{:02X}",
            id & 0xFFFF,
            id >> 16,
            sub & 0xFFFF,
            sub >> 16,
            class >> 16,
            class >> 8 & 0xFF,
            class & 0xFF
        )
    }
}

impl Function {
    /// Address, size and "is in port space" of base address register `index`. None: not there, or the upper half
    /// of a 64 bit one. The device does not answer while its size is asked for.
    #[cfg(feature = "linux-drivers")]
    pub fn bar(self, index: u32) -> Option<(u64, u64, bool)> {
        let found = self.probe_bar(index);
        if let Some((start, size, false)) = found {
            if start >= 4 << 30 {
                crate::paging::map_device(start, size);
            }
        }
        found
    }

    /// `bar` without the mapping.
    fn probe_bar(self, index: u32) -> Option<(u64, u64, bool)> {
        // only plain devices have six; a bridge has two
        let count = if self.read(0x0C) >> 16 & 0x7F == 0 { 6 } else { 2 };
        if index >= count {
            return None;
        }
        let wide = |value: u32| value & 1 == 0 && value >> 1 & 3 == 2;
        let mut at = 0;
        while at < index {
            at += if wide(self.read(0x10 + at * 4)) { 2 } else { 1 };
        }
        if at != index {
            return None;
        }
        let register = 0x10 + index * 4;
        let low = self.read(register);
        let (ports, two) = (low & 1 != 0, wide(low) && index + 1 < count);
        let high = if two { self.read(register + 4) } else { 0 };
        let enabled = crate::cpu::interrupts_enabled();
        crate::cpu::cli();
        let mask = {
            let command = self.read(4) & 0xFFFF;
            self.write(4, command & !3);
            self.write(register, !0);
            let mut mask = u64::from(self.read(register));
            self.write(register, low);
            if two {
                self.write(register + 4, !0);
                mask |= u64::from(self.read(register + 4)) << 32;
                self.write(register + 4, high);
            } else {
                mask |= 0xFFFF_FFFF << 32;
            }
            self.write(4, command);
            mask
        };
        if enabled {
            crate::cpu::sti();
        }
        let flags = if ports { 3 } else { 0xF };
        let mask = mask & !flags;
        // an unused register reads zero
        if mask << 32 == 0 && !two {
            return None;
        }
        let size = if ports { u64::from((!(mask as u32)).wrapping_add(1) & 0xFFFF) } else { (!mask).wrapping_add(1) };
        let start = (u64::from(high) << 32 | u64::from(low)) & !flags;
        Some((start, size, ports))
    }

    /// The configuration space offset of the capability `id`, if the device has it.
    pub fn capability(self, id: u8) -> Option<u32> {
        if self.read(4) >> 16 & 0x10 == 0 {
            return None; // no capability list
        }
        let mut at = self.read(0x34) & 0xFC;
        for _ in 0..48 {
            if at < 0x40 {
                return None;
            }
            let header = self.read(at);
            if header & 0xFF == id as u32 {
                return Some(at);
            }
            at = header >> 8 & 0xFC;
        }
        None
    }

    /// Routes the device's interrupt to `handler` through MSI-X or MSI (one message, vector 0 of the device) and
    /// turns the pin interrupt off. Returns the vector, or None if the device cannot send messages.
    pub fn message_interrupt(self, name: &'static str, handler: crate::irq::Handler, data: u64) -> Option<u32> {
        self.message_interrupt_at(0, name, handler, data)
    }

    /// The same through plain MSI even where the device has MSI-X (whose table would need device-specific routing,
    /// like the 82574's IVAR register).
    pub fn msi_interrupt(self, name: &'static str, handler: crate::irq::Handler, data: u64) -> Option<u32> {
        self.message_at(0, false, name, handler, data)
    }

    /// The same for message `index` of the device; every index above 0 needs an MSI-X table that has it.
    pub fn message_interrupt_at(
        self,
        index: u32,
        name: &'static str,
        handler: crate::irq::Handler,
        data: u64,
    ) -> Option<u32> {
        self.message_at(index, true, name, handler, data)
    }

    fn message_at(
        self,
        index: u32,
        allow_msix: bool,
        name: &'static str,
        handler: crate::irq::Handler,
        data: u64,
    ) -> Option<u32> {
        let destination = crate::cpu::message_destination()?;
        let address = 0xFEE0_0000 | destination << 12;
        let msix = self.capability(0x11).filter(|_| allow_msix);
        let msi = self.capability(0x05).filter(|_| index == 0);
        let table_has = |cap: u32| (self.read(cap) >> 16 & 0x7FF) >= index;
        if index > 0 && !msix.is_some_and(table_has) {
            return None;
        }
        // the table's entry, if it lies in a memory BAR that can be written
        let msix = msix.and_then(|cap| Some((cap, self.msix_entry(cap, index)?)));
        if msix.is_none() && msi.is_none() {
            return None;
        }
        let vector = crate::irq::register(name, handler, data)?;
        if let Some((cap, entry)) = msix {
            let entry = crate::phys::ptr::<u32>(entry);
            let control = self.read(cap);
            // SAFETY: `msix_entry` found the 16 bytes inside a memory BAR, which is mapped
            unsafe {
                // mask the function while the table is written
                self.write(cap, control | 1 << 30);
                entry.add(3).write_volatile(1); // vector masked
                entry.write_volatile(address);
                entry.add(1).write_volatile(0);
                entry.add(2).write_volatile(vector);
                entry.add(3).write_volatile(0);
            }
            // enable (bit 31 of the dword at the capability), unmask the function (bit 30)
            self.write(cap, (self.read(cap) & !(1 << 30)) | 1 << 31);
            self.write(4, self.read(4) & 0xFFFF | 1 << 10); // no pin interrupts
            crate::irq::set_mask(vector, mask_msix_entry, entry as u64);
            return Some(vector);
        }
        let cap = msi?;
        let control = self.read(cap) >> 16;
        let wide = control & 0x80 != 0;
        self.write(cap + 4, address);
        if wide {
            self.write(cap + 8, 0);
            self.write(cap + 12, vector);
        } else {
            self.write(cap + 8, vector);
        }
        // enable, one message (clear the multiple message enable bits)
        self.write(cap, (self.read(cap) & !(0x7 << 20)) | 1 << 16);
        self.write(4, self.read(4) & 0xFFFF | 1 << 10);
        if control & 0x100 != 0 {
            // per-vector masking: the mask bits follow the data register
            let mask_bits = cap + if wide { 16 } else { 12 };
            crate::irq::set_mask(vector, mask_msi, u64::from(self.0) << 8 | u64::from(mask_bits));
        }
        Some(vector)
    }
}

impl Function {
    /// Where entry `index` of the MSI-X table lies. The device names the BAR and the offset, so both are checked;
    /// None if the entry is not inside a memory BAR.
    fn msix_entry(self, cap: u32, index: u32) -> Option<u64> {
        let table = self.read(cap + 4);
        let (bar, offset) = (table & 7, u64::from(table & !7) + u64::from(index) * 16);
        let location = self.location();
        let sized = BARS.lock().0.iter().find(|b| b.location == location && b.index == bar && b.size != 0).copied();
        let (start, size) = match sized {
            Some(b) => (b.start, b.size),
            // display cards are not sized at boot
            None => self.probe_bar(bar).filter(|b| !b.2).map(|b| (b.0, b.1))?,
        };
        if start == 0 || offset + 16 > size {
            return None;
        }
        if start >= 4 << 30 {
            crate::paging::map_device(start, size);
        }
        start.checked_add(offset)
    }
}

/// Masks an MSI-X table entry (an interrupt storm): `entry` is its address, the vector control dword is the fourth.
fn mask_msix_entry(entry: u64) {
    // SAFETY: the entry lies in the device's table, mapped uncached like all BARs; set in `message_interrupt_at`
    unsafe { (entry as *mut u32).add(3).write_volatile(1) }
}

/// Masks message 0 of an MSI capability with per-vector masking: the function << 8 | the mask register's offset.
fn mask_msi(at: u64) {
    let function = Function((at >> 8) as u32);
    let reg = (at & 0xFF) as u32;
    function.write(reg, function.read(reg) | 1);
}

pub fn for_each(mut visit: impl FnMut(Function)) {
    for bus in 0..256u32 {
        for device in 0..32u32 {
            let base = 0x8000_0000 | bus << 16 | device << 11;
            if Function(base).read(0) & 0xFFFF == 0xFFFF {
                continue;
            }
            let functions = if Function(base).read(0x0C) & 0x80_0000 != 0 { 8 } else { 1 };
            for f in 0..functions {
                let function = Function(base | f << 8);
                if function.read(0) & 0xFFFF != 0xFFFF {
                    visit(function);
                }
            }
        }
    }
}

/// A memory BAR as sized at boot.
#[derive(Clone, Copy)]
pub struct MemoryBar {
    pub location: (u32, u32, u32),
    pub index: u32,
    pub start: u64,
    pub size: u64,
}

const NO_BAR: MemoryBar = MemoryBar { location: (0, 0, 0), index: 0, start: 0, size: 0 };
/// The memory BARs found at boot and how many; a fixed table, as the heap still moves then.
static BARS: Lock<([MemoryBar; 128], usize)> = Lock::new(([NO_BAR; 128], 0));

/// Sizes the memory BARs once, before anything uses the devices: asking turns a device's decoding off for a moment.
/// Host bridges are left alone, which some do not survive, and so are display cards: the firmware draws the screen
/// through them (their driver asks, `bar`).
pub fn size_at_boot(mut visit: impl FnMut(u64, u64)) {
    for_each(|f| {
        let class = f.class();
        if class >> 16 == 3 || class >> 8 == 0x0600 {
            return;
        }
        for index in 0..6 {
            if let Some((start, size, false)) = f.probe_bar(index) {
                if start == 0 {
                    continue;
                }
                let mut bars = BARS.lock();
                let at = bars.1;
                if let Some(slot) = bars.0.get_mut(at) {
                    *slot = MemoryBar { location: f.location(), index, start, size };
                    bars.1 = at + 1;
                }
                drop(bars);
                visit(start, size);
            }
        }
    });
}

/// The memory BARs sized at boot.
pub fn memory_bars() -> alloc::vec::Vec<MemoryBar> {
    let bars = BARS.lock();
    bars.0[..bars.1].to_vec()
}

pub fn list() {
    for_each(|f| {
        let id = f.read(0);
        println!(
            "{}:{}.{}  {:x}:{:x}  class {:x}",
            f.0 >> 16 & 0xFF,
            f.0 >> 11 & 31,
            f.0 >> 8 & 7,
            id & 0xFFFF,
            id >> 16,
            f.class()
        );
    });
}
