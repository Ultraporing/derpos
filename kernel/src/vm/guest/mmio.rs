//! An access of the guest to device registers in memory (the APICs, the AHCI controller): a nested page fault, as nothing is mapped there. The
//! instruction is read from the guest's memory through its page tables and carried out here.

use super::apic::{self, Written};
use super::insn::{self, Operation, Source};
use super::ioapic;
use super::space::Paging;
use super::vcpu::Vcpu;
use alloc::format;
use alloc::string::String;

/// Where the devices of a PC lie below 4 GiB, for firmware: it may place them from 2 GiB or the end of RAM on.
const DEVICES: core::ops::Range<u64> = 0x8000_0000..1 << 32;

impl Vcpu {
    pub(super) fn paging(&self) -> Paging {
        let c = &self.control;
        Paging { cr0: c.cr0(), cr3: c.cr3(), cr4: c.cr4(), efer: c.efer() }
    }

    /// Does the guest run 64 bit code, and else is its code segment a 32 bit one?
    pub(super) fn code_size(&self) -> (bool, bool) {
        let attributes = self.control.descriptor(1).1;
        let long = self.control.efer() & 1 << 10 != 0 && attributes & 1 << 9 != 0;
        (long, attributes & 1 << 10 != 0)
    }

    /// The bytes of the instruction the guest stands on (as many as are readable, at most 15).
    pub(super) fn code(&mut self) -> ([u8; 15], usize) {
        let base = if self.code_size().0 { 0 } else { self.control.descriptor(1).3 };
        let rip = base.wrapping_add(self.control.rip_full());
        let paging = self.paging();
        let mut space = self.shared.ram.space();
        let mut code = [0; 15];
        for (i, byte) in code.iter_mut().enumerate() {
            let at = paging.translate(&mut space, rip.wrapping_add(i as u64), false, false).ok();
            let mut b = [0];
            if !at.is_some_and(|at| space.read(at, &mut b)) {
                return (code, i);
            }
            let [b] = b;
            *byte = b;
        }
        (code, 15)
    }

    fn register(&mut self, index: u8) -> u64 {
        let r = &mut self.registers;
        match index {
            0 => self.control.rax(),
            1 => r.rcx,
            2 => r.rdx,
            3 => r.rbx,
            4 => self.control.rsp_full(),
            5 => r.rbp,
            6 => r.rsi,
            7 => r.rdi,
            n => r.r8_to_r15[usize::from(n & 7)],
        }
    }

    fn set_register(&mut self, index: u8, value: u64) {
        let r = &mut self.registers;
        match index {
            0 => self.control.set_rax(value),
            1 => r.rcx = value,
            2 => r.rdx = value,
            3 => r.rbx = value,
            4 => self.control.set_rsp_full(value),
            5 => r.rbp = value,
            6 => r.rsi = value,
            7 => r.rdi = value,
            n => r.r8_to_r15[usize::from(n & 7)] = value,
        }
    }

    /// A write of CR8 that was intercepted while an interrupt window was wanted.
    pub(super) fn task_priority_write(&mut self) -> Result<(), String> {
        let (code, length) = self.code();
        let (register, size) = insn::decode_cr8_write(&code[..length])
            .ok_or_else(|| format!("unsupported write of CR8 at {:#x}", self.control.rip_full()))?;
        let value = self.register(register);
        if value > 0xF {
            self.control.inject_exception(13, Some(0));
            return Ok(());
        }
        // the loop asks for the window again if something still waits for it
        self.control.close_window();
        self.control.set_task_class(value as u8);
        self.apic.tpr = (value as u8) << 4;
        self.control.advance(size.into());
        Ok(())
    }

    /// Serves a nested page fault; an address that belongs to no device ends the guest.
    pub(super) fn memory_fault(&mut self) -> Result<(), String> {
        let (error, address) = self.control.exit_info();
        let rip = self.control.rip_full();
        let lost = || format!("the guest used memory it has not ({address:#x}, error {error:#x}, at {rip:#x})");
        let page = address & !0xFFF;
        // not an instruction fetch (bit 4), and the access itself, not a walk of the guest's tables (bit 33)
        let apics = page == apic::BASE || page == ioapic::BASE;
        let register = !apics && self.shared.pci.lock().decodes(address);
        // firmware looks for devices a PC may have (a TPM, an HPET): there is nothing there
        let empty = self.shared.firmware && DEVICES.contains(&address);
        if !apics && !register && !empty || error & 1 << 4 != 0 || error & 1 << 33 != 0 {
            return Err(lost());
        }
        // 16 bit code does not reach these addresses
        let (long, big) = self.code_size();
        let (code, length) = self.code();
        let instruction = (long || big)
            .then(|| insn::decode(&code[..length], long))
            .flatten()
            .ok_or_else(|| format!("unsupported access to a device register at {address:#x} (at {rip:#x})"))?;
        let (offset, size) = ((address & 0xFFF) as u16, instruction.size);
        match instruction.operation {
            Operation::Load { index, high, width, signed } => {
                // the registers are 32 bits wide; narrower reads take their part
                let value = if apics || register {
                    let wide = if apics {
                        self.device_read(page, offset & !3)
                    } else {
                        self.shared.pci.lock().memory_read(address & !3)
                    };
                    let mut value = u64::from(wide >> (8 * u32::from(offset & 3)));
                    if register && size == 8 {
                        value |= u64::from(self.shared.pci.lock().memory_read((address & !3) + 4)) << 32;
                    }
                    value
                } else {
                    u64::MAX
                };
                let value = insn::loaded(self.register(index), value, size, width, high, signed);
                self.set_register(index, value);
            }
            Operation::Store(source) => {
                let value = match source {
                    Source::Immediate(value) => value,
                    Source::Register { index, high } => self.register(index) >> if high { 8 } else { 0 },
                };
                if apics && offset & 3 == 0 && size >= 4 {
                    self.device_write(page, offset, value as u32);
                }
                if register && offset & 3 == 0 && size >= 4 {
                    let mut pci = self.shared.pci.lock();
                    pci.memory_write(address, value as u32, self.shared.ram.mem());
                    if size == 8 {
                        pci.memory_write(address + 4, (value >> 32) as u32, self.shared.ram.mem());
                    }
                    self.shared.pci_lines(&mut pci);
                    drop(pci);
                    self.call_boot_processor();
                }
            }
        }
        self.control.set_instruction(rip.wrapping_add(instruction.length.into()));
        self.control.end_shadow();
        Ok(())
    }

    fn device_read(&mut self, page: u64, offset: u16) -> u32 {
        if page == apic::BASE {
            let now = self.shared.apic_now();
            if !self.apic.enabled {
                return u32::MAX;
            }
            self.apic.read(offset, now)
        } else {
            self.shared.legacy.lock().irqs.ioapic.read(offset)
        }
    }

    fn device_write(&mut self, page: u64, offset: u16, value: u32) {
        let shared = &self.shared;
        if page == ioapic::BASE {
            shared.legacy.lock().irqs.ioapic.write(offset, value, &shared.bus);
        } else if self.apic.enabled {
            match self.apic.write(offset, value, shared.apic_now()) {
                Some(Written::Ended(vector)) => shared.legacy.lock().irqs.ioapic.end(vector, &shared.bus),
                Some(Written::Send(command, destination)) => shared.bus.send(self.index, command, destination),
                None => {}
            }
            if matches!(offset, 0xD0 | 0xE0 | 0xF0) {
                shared.bus.publish(self.index, &self.apic);
            }
            if offset == 0x80 {
                self.control.set_task_class(self.apic.tpr >> 4);
            }
        }
    }
}
