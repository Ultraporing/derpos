//! DPMI: hardware interrupts between the modes, and the program's protected mode vectors (INT 31h 0204/0205, INT 21h
//! 25h/35h, the virtual interrupt flag 0900-0902).
//!
//! An interrupt goes to the program's protected mode handler if it set one, whatever mode the guest is in (from real
//! mode through `interrupt_enter`); otherwise to the real mode vector if the program or a resident part of it changed
//! that. INT 1Ch, which the BIOS calls for every timer tick, follows the same rule.

use super::dpmi::{HOST_CODE, IRQ_BASE, STUBS};
use super::dpmi_exc::is_code;
use super::timer::{DEFAULT_8, DEFAULT_IRET};
use super::{BIOS, Dos, Host};

const INTERRUPT_FLAG: u16 = 0x200;
const USER_TICK: usize = 0x1C;

impl<H: Host> Dos<H> {
    /// The gate of the interrupt `vector` as the program sees it (the hardware interrupts 8-15 are moved).
    fn slot(vector: u8) -> usize {
        if (8..16).contains(&vector) { (IRQ_BASE + vector - 8) as usize } else { vector as usize }
    }

    /// The protected mode vector: the program's handler, or the host's stub.
    pub(super) fn pm_vector(&self, vector: u8) -> (u16, u32) {
        match self.dpmi.hooks[vector as usize] {
            (0, _) => (HOST_CODE, (STUBS + Self::slot(vector) * 4) as u32),
            hook => hook,
        }
    }

    /// Sets the protected mode vector to a handler of the program or back to the host's stub; `false` for a selector
    /// that is neither.
    pub(super) fn set_pm_vector(&mut self, vector: u8, sel: u16, offset: u32) -> bool {
        let offset = if self.dpmi.bit32 { offset } else { offset & 0xFFFF };
        let slot = Self::slot(vector);
        let stub = (HOST_CODE, (STUBS + slot * 4) as u32);
        if (sel, offset) == stub {
            self.dpmi.hooks[vector as usize] = (0, 0);
        } else if self.ldt_get(sel).is_some() {
            self.dpmi.hooks[vector as usize] = (sel, offset);
        } else {
            return false;
        }
        self.set_gate(slot, sel, offset);
        true
    }

    /// The program's own handler of `vector`, if there is one that can be called.
    fn pm_handler(&self, vector: usize) -> Option<(u16, u32)> {
        let (sel, offset) = self.dpmi.hooks[vector];
        self.ldt_get(sel).filter(|&d| is_code(d)).map(|_| (sel, offset))
    }

    /// The protected mode handler for a hardware interrupt that comes in real mode.
    pub(super) fn pm_irq_handler(&mut self, irq: u8) -> Option<(u16, u32)> {
        if !self.dpmi.active {
            return None;
        }
        self.pm_handler(8 + irq as usize).or_else(|| {
            let bios = irq == 0 && self.vector(8) == (DEFAULT_8, BIOS);
            if bios { self.pm_handler(USER_TICK) } else { None }
        })
    }

    /// Puts hardware interrupt `irq` (0-7) into the guest if it can take one now.
    pub(super) fn raise(&mut self, irq: u8) -> bool {
        if !self.machine.protected() {
            if let Some(handler) = self.pm_irq_handler(irq) {
                // the BIOS, which calls INT 1Ch for a tick, would end the interrupt
                let eoi = self.pm_handler(8 + irq as usize).is_none();
                return self.machine.ready() && self.interrupt_enter(handler, eoi);
            }
        }
        self.machine.inject(self.timer.base + irq)
    }

    /// The host's stub of hardware interrupt `irq` runs in protected mode: the program has no handler there, or its
    /// handler passes the interrupt on.
    pub(super) fn irq_unhooked(&mut self, irq: u8) {
        let vector = 8 + irq as usize;
        let default = if irq == 0 { DEFAULT_8 } else { DEFAULT_IRET };
        if self.vector(vector) != (default, BIOS) {
            // the program's real mode handler; it ends the interrupt itself
            if !self.reflect(vector, false) {
                self.pic_eoi();
            }
            return;
        }
        self.pic_eoi();
        if irq != 0 {
            return;
        }
        if let Some((sel, offset)) = self.pm_handler(USER_TICK) {
            self.chain(sel, offset);
        } else if self.vector(USER_TICK) != (DEFAULT_IRET, BIOS) {
            self.reflect(vector, false);
        }
    }

    /// The program calls a software interrupt the host does not serve, or passes one on: a real mode handler gets it
    /// with the program's registers and gives its own back; without one nothing happens.
    pub(super) fn reflect_software(&mut self, vector: usize) {
        if self.vector(vector) != (DEFAULT_IRET, BIOS) {
            self.reflect(vector, true);
        }
    }

    /// The stub goes on in a handler of the program instead of returning; the handler's IRET then returns.
    fn chain(&mut self, sel: u16, offset: u32) {
        let (ss, attributes, _, _) = self.machine.descriptor(2);
        let flags = self.pushed(2).unwrap_or(0) & !(INTERRUPT_FLAG as u32 | 0x100);
        let frame = self.iret_frame(offset, sel, flags);
        let Some(sp) = self.stack_pointer(attributes).checked_sub(frame.len() as u32) else { return };
        if let Some(room) = self.client(ss, sp, frame.len()) {
            room.copy_from_slice(&frame);
            self.machine.set_esp(sp);
        }
    }

    /// INT 31h 0900-0902: gets the program's interrupt flag into AL and, except for 0902, sets it.
    pub(super) fn virtual_interrupts(&mut self, function: u8) {
        let before = self.pushed(2).unwrap_or(0) as u16 & INTERRUPT_FLAG != 0;
        if function < 2 {
            self.flag(INTERRUPT_FLAG, function == 1);
        }
        self.set_al(before as u8);
    }
}
