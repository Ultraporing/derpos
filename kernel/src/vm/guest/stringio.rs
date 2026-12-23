//! `INS` and `OUTS`, with and without `REP`: firmware reads its configuration that way. The instruction is decoded
//! from the guest's code, the memory is reached through its page tables. At most `BATCH` elements are moved per exit;
//! the instruction stays until its count is used up, so interrupts still arrive.

use super::insn;
use super::vcpu::Vcpu;
use alloc::format;
use alloc::string::String;

const BATCH: u64 = 4096;
const DIRECTION: u32 = 1 << 10;

impl Vcpu {
    pub(super) fn string_port(&mut self) -> Result<(), String> {
        let (info, next) = self.control.exit_info();
        let port = (info >> 16) as u16;
        let (code, length) = self.code();
        let (long, big) = self.code_size();
        let string = insn::decode_string(&code[..length], long, big)
            .filter(|s| s.out == (info & 1 == 0))
            .ok_or_else(|| format!("unsupported string access to port {port:#x}"))?;
        let mask = u64::MAX >> (64 - 8 * u32::from(string.address));
        // RCX, RSI, RDI: a 32 bit address clears the upper half, a 16 bit one keeps the rest
        let merged = |old: u64, new: u64| match string.address {
            2 => old & !mask | new & mask,
            _ => new & mask,
        };
        let count = if string.repeat { self.registers.rcx & mask } else { 1 };
        let base = if long && string.segment < 4 { 0 } else { self.control.descriptor(string.segment).3 };
        let paging = self.paging();
        let user = self.control.cpl() == 3;
        let size = usize::from(string.size);
        let backwards = self.control.eflags() & DIRECTION != 0;
        for done in 0..count.min(BATCH) {
            let pointer = if string.out { self.registers.rsi } else { self.registers.rdi };
            let linear = base.wrapping_add(pointer & mask);
            // every byte is translated before the port is touched, so a fault loses nothing
            let mut at = [0u64; 4];
            for (i, at) in at.iter_mut().enumerate().take(size) {
                let linear = linear.wrapping_add(i as u64);
                let linear = if long { linear } else { linear & 0xFFFF_FFFF };
                match paging.translate(&mut self.shared.ram.space(), linear, !string.out, user) {
                    Ok(found) => *at = found,
                    Err(error) => {
                        self.control.set_cr2(linear);
                        self.control.inject_exception(14, Some(error));
                        return Ok(());
                    }
                }
            }
            let lost = |at| format!("string access to memory the guest has not ({at:#x})");
            if string.out {
                let mut value = [0; 4];
                for (byte, &at) in value.iter_mut().zip(&at[..size]) {
                    if !self.shared.ram.space().read(at, core::slice::from_mut(byte)) {
                        return Err(lost(at));
                    }
                }
                self.port_out(port, string.size, u32::from_le_bytes(value))?;
            } else {
                let value = self.port_in(port, string.size).to_le_bytes();
                for (&byte, &at) in value.iter().zip(&at[..size]) {
                    if !self.shared.ram.space().write(at, &[byte]) {
                        return Err(lost(at));
                    }
                }
            }
            let step = if backwards { pointer.wrapping_sub(size as u64) } else { pointer.wrapping_add(size as u64) };
            if string.out {
                self.registers.rsi = merged(pointer, step);
            } else {
                self.registers.rdi = merged(pointer, step);
            }
            if string.repeat {
                self.registers.rcx = merged(self.registers.rcx, count - done - 1);
            }
        }
        if count <= BATCH {
            self.control.set_instruction(next);
            self.control.end_shadow();
        }
        Ok(())
    }
}
