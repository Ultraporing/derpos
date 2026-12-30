//! DPMI: hardware interrupts between the modes, and the program's protected mode vectors (INT 31h 0204/0205, INT 21h
//! 25h/35h, the virtual interrupt flag 0900-0902).
//!
//! An interrupt goes to the program's protected mode handler if it set one, whatever mode the guest is in (from real
//! mode through `interrupt_enter`); otherwise to the real mode vector if the program or a resident part of it changed
//! that. INT 1Ch, which the BIOS calls for every timer tick, follows the same rule.
//!
//! Software interrupts that real mode code calls stay in real mode, except the three DPMI names: INT 1Ch, 23h (Ctrl+C)
//! and 24h (critical error) reach the program's protected mode handler (`pass_up`).

use super::dpmi::{HOST_CODE, IRQ_BASE, STUBS};
use super::dpmi_exc::is_code;
use super::dpmi_frames::Frame;
use super::timer::{DEFAULT_1C, DEFAULT_8, DEFAULT_9, DEFAULT_IRET};
use super::{BIOS, Dos, Host};

const INTERRUPT_FLAG: u16 = 0x200;
const USER_TICK: usize = 0x1C;
/// The real mode software interrupts that reach a protected mode handler; their default vectors are stubs of the host.
const PASSED_UP: [usize; 3] = [USER_TICK, 0x23, 0x24];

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
                let eoi = self.pm_handler(8 + irq as usize).is_none().then_some(irq);
                return self.machine.ready() && self.interrupt_enter(handler, eoi);
            }
        }
        self.machine.inject(self.timer.base + irq)
    }

    /// The host's stub of hardware interrupt `irq` runs in protected mode: the program has no handler there, or its
    /// handler passes the interrupt on.
    pub(super) fn irq_unhooked(&mut self, irq: u8) {
        let vector = 8 + irq as usize;
        let default = match irq {
            0 => DEFAULT_8,
            1 => DEFAULT_9,
            _ => DEFAULT_IRET,
        };
        if self.vector(vector) != (default, BIOS) {
            // the program's real mode handler; it ends the interrupt itself
            if !self.reflect(vector, false) {
                self.pic_eoi(Some(irq));
            }
            return;
        }
        self.pic_eoi(Some(irq));
        if irq != 0 {
            return;
        }
        if let Some((sel, offset)) = self.pm_handler(USER_TICK) {
            self.chain(sel, offset);
        } else if self.vector(USER_TICK) != (DEFAULT_1C, BIOS) {
            self.reflect(vector, false);
        }
    }

    /// The program calls a software interrupt the host does not serve, or passes one on: a real mode handler gets it
    /// with the program's registers and gives its own back; without one nothing happens.
    pub(super) fn reflect_software(&mut self, vector: usize) {
        let default = if PASSED_UP.contains(&vector) { vector as u16 * 4 } else { DEFAULT_IRET };
        if self.vector(vector) != (default, BIOS) {
            self.reflect(vector, true);
        }
    }

    /// Which of the passed up interrupts a real mode call of the program is for: the one it simulates (0300), or the
    /// one whose real mode vector (the current one or the host's stub) it calls as a procedure (0301, 0302). Such a
    /// call is how a protected mode handler reaches the old handler, so it must not come back to that handler.
    pub(super) fn passed_up_call(&mut self, simulated: Option<usize>, target: (u16, u16)) -> Option<usize> {
        if let Some(vector) = simulated {
            return PASSED_UP.contains(&vector).then_some(vector);
        }
        PASSED_UP.into_iter().find(|&v| {
            let (ip, cs) = self.vector(v);
            target == (cs, ip) || target == (BIOS, v as u16 * 4)
        })
    }

    /// Real mode code reached the host's stub of INT 1Ch, 23h or 24h: the program's protected mode handler gets the
    /// general registers and gives its own back; the stub's IRET then returns to the caller with its flags. Nothing
    /// happens if the code runs on behalf of this vector already (a handler that passed it on or calls the old one).
    pub(super) fn pass_up(&mut self, vector: usize) {
        if self.rm_call || !self.dpmi.active || self.machine.protected() {
            return;
        }
        let busy = self.dpmi.frames.iter().any(|f| match f {
            Frame::PassedUp { vector: v, .. } | Frame::Reflected { vector: v, .. } => *v == vector,
            Frame::Call { calls, .. } => *calls == Some(vector),
            _ => false,
        });
        if let (false, Some(handler)) = (busy, self.pm_handler(vector)) {
            self.software_enter(handler, vector);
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
