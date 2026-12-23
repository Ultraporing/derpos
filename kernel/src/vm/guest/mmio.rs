//! An access of the guest to the registers of the APICs: a nested page fault, as nothing is mapped there. The
//! instruction is read from the guest's memory through its page tables and carried out here.

use super::insn::{self, Operation, Source};
use super::{Guest, apic, ioapic};
use alloc::format;
use alloc::string::String;

const PRESENT: u64 = 1;
const LARGE: u64 = 1 << 7;
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;

/// A little endian number in the guest's memory.
fn qword(ram: &[u8], at: u64) -> Option<u64> {
    let at = usize::try_from(at).ok()?;
    Some(u64::from_le_bytes(ram.get(at..at.checked_add(8)?)?.try_into().ok()?))
}

/// Where the linear address `at` lies in guest memory, by the 4 level tables at `cr3`.
fn walk(ram: &[u8], cr3: u64, at: u64) -> Option<u64> {
    let mut table = cr3 & ADDRESS;
    for shift in [39, 30, 21, 12] {
        let entry = qword(ram, table + (at >> shift & 511) * 8)?;
        if entry & PRESENT == 0 {
            return None;
        }
        if shift == 12 || entry & LARGE != 0 && shift < 39 {
            let inside = (1u64 << shift) - 1;
            return Some(entry & ADDRESS & !inside | at & inside);
        }
        table = entry & ADDRESS;
    }
    None
}

impl Guest {
    /// The bytes of the instruction the guest stands on (as many as are readable, at most 15).
    fn code(&mut self, long: bool) -> ([u8; 15], usize) {
        let paging = self.control.cr0() >> 31 & 1 != 0;
        let cr3 = self.control.cr3();
        let base = if long { 0 } else { self.control.descriptor(1).3 };
        let rip = base.wrapping_add(self.control.rip_full());
        let ram = self.ram.bytes();
        let mut code = [0; 15];
        for (i, byte) in code.iter_mut().enumerate() {
            let linear = rip.wrapping_add(i as u64);
            let at = if paging { walk(ram, cr3, linear) } else { Some(linear & 0xFFFF_FFFF) };
            let Some(&b) = at.and_then(|at| ram.get(usize::try_from(at).ok()?)) else { return (code, i) };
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

    /// Serves a nested page fault; an address that belongs to no device ends the guest.
    pub(super) fn memory_fault(&mut self) -> Result<(), String> {
        let (error, address) = self.control.exit_info();
        let rip = self.control.rip_full();
        let lost = || format!("the guest used memory it has not ({address:#x}, error {error:#x}, at {rip:#x})");
        let page = address & !0xFFF;
        // not an instruction fetch (bit 4), and the access itself, not a walk of the guest's tables (bit 33)
        if page != apic::BASE && page != ioapic::BASE || error & 1 << 4 != 0 || error & 1 << 33 != 0 {
            return Err(lost());
        }
        // 16 bit code does not reach these addresses
        let code_segment = self.control.descriptor(1).1;
        let long = self.control.efer() & 1 << 10 != 0 && code_segment & 1 << 9 != 0;
        let (code, length) = self.code(long);
        let instruction = (long || code_segment & 1 << 10 != 0)
            .then(|| insn::decode(&code[..length], long))
            .flatten()
            .ok_or_else(|| format!("unsupported access to a device register at {address:#x} (at {rip:#x})"))?;
        let (offset, size) = ((address & 0xFFF) as u16, instruction.size);
        match instruction.operation {
            Operation::Load { index, high, width, signed } => {
                // the registers are 32 bits wide; narrower reads take their part
                let value = self.device_read(page, offset & !3) >> (8 * u32::from(offset & 3));
                let value = insn::loaded(self.register(index), value.into(), size, width, high, signed);
                self.set_register(index, value);
            }
            Operation::Store(source) => {
                let value = match source {
                    Source::Immediate(value) => value,
                    Source::Register { index, high } => self.register(index) >> if high { 8 } else { 0 },
                };
                if offset & 3 == 0 && size >= 4 {
                    self.device_write(page, offset, value as u32);
                }
            }
        }
        self.control.set_instruction(rip.wrapping_add(instruction.length.into()));
        self.control.end_shadow();
        Ok(())
    }

    fn device_read(&mut self, page: u64, offset: u16) -> u32 {
        if page == apic::BASE {
            let now = self.apic_now();
            if !self.irqs.apic.enabled {
                return u32::MAX;
            }
            self.irqs.apic.read(offset, now)
        } else {
            self.irqs.ioapic.read(offset)
        }
    }

    fn device_write(&mut self, page: u64, offset: u16, value: u32) {
        let now = self.apic_now();
        let irqs = &mut self.irqs;
        if page == ioapic::BASE {
            irqs.ioapic.write(offset, value, &mut irqs.apic);
        } else if irqs.apic.enabled {
            if let Some(vector) = irqs.apic.write(offset, value, now) {
                irqs.ioapic.end(vector, &mut irqs.apic);
            }
            if offset == 0x80 {
                self.control.set_task_class(irqs.apic.tpr >> 4);
            }
        }
    }
}
