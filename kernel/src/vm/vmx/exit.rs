//! Why the guest left: the exit reason in the common terms. What VT-x asks more of the host than AMD-V (CR0, CR4 and
//! CR8 accesses, events cut off by the exit) is carried out here.

use super::Vmx;
use super::caps::read;
use super::fields::*;
use super::guest::{CR0_NE, CR4_HIDDEN, CR4_PKE};
use crate::vm::hv::{Event, Hardware, Io, Reason, Registers, TaskSource, TaskSwitch};
use core::arch::asm;

const INTERRUPTIBILITY_NMI: u32 = 1 << 3;

impl Vmx {
    pub(super) fn exit(&mut self, registers: &mut Registers) -> Reason {
        let reason = read(EXIT_REASON) as u32;
        let qualification = read(EXIT_QUALIFICATION);
        self.length = read(EXIT_LENGTH);
        // the entry itself failed: the guest's state is not one the CPU runs
        if reason & 0xFFFF == 41 {
            return Reason::MachineCheck; // during the entry
        }
        if reason >> 31 != 0 {
            crate::println!("[VT-x: the guest's state is invalid, exit reason {}]", reason & 0xFFFF);
            return Reason::Other(reason.into());
        }
        // what a task gate was invoked by is consumed by the switch, not delivered again
        if reason & 0xFFFF == 9 {
            return self.task_switch(qualification);
        }
        self.keep_cut_event(qualification);
        match reason & 0xFFFF {
            0 => self.exception(qualification),
            1 => Reason::HostInterrupt, // still pending: taken when interrupts are on again
            2 => Reason::Shutdown,
            7 => {
                if self.iret {
                    Reason::Iret
                } else {
                    Reason::Window
                }
            }
            8 => {
                self.nmi_window = false;
                Reason::NmiWindow
            }
            10 => Reason::Cpuid,
            12 => Reason::Halt,
            13 => Reason::CacheDrop,
            54 => Reason::CacheFlush,
            // the guest's turn is over: the host's pending interrupts are taken, and the threads get theirs
            52 => Reason::HostInterrupt,
            // GETSEC, RDPMC, the VMX instructions, MWAIT, MONITOR, INVEPT, INVVPID, VMFUNC
            11 | 15 | 19..=27 | 36 | 39 | 50 | 53 | 59 => Reason::Undefined,
            18 => Reason::Hypercall,
            28 => self.control_register(qualification, registers),
            30 => Reason::Io(Io {
                port: (qualification >> 16) as u16,
                bytes: (qualification & 7) as u8 + 1,
                input: qualification & 1 << 3 != 0,
                string: qualification & 1 << 4 != 0,
                next: self.guest.rip.wrapping_add(self.length),
            }),
            31 => Reason::Msr { write: false },
            32 => Reason::Msr { write: true },
            48 => Reason::MemoryFault {
                address: read(GUEST_PHYSICAL_ADDRESS),
                error: qualification,
                fetch: qualification & 1 << 2 != 0,
                walk: qualification & 1 << 7 != 0 && qualification & 1 << 8 == 0,
            },
            55 => Reason::Xsetbv,
            code => Reason::Other(code.into()),
        }
    }

    fn task_switch(&mut self, qualification: u64) -> Reason {
        let source = match qualification >> 30 & 3 {
            0 => TaskSource::Call,
            1 => TaskSource::Iret,
            2 => TaskSource::Jump,
            _ => TaskSource::Gate,
        };
        let cut = read(CUT_EVENT) as u32;
        let event = (source == TaskSource::Gate && cut >> 31 != 0).then(|| (cut, read(CUT_ERROR_CODE) as u32));
        // an NMI through a gate blocks the next ones, an IRET ends that
        if event.is_some_and(|(info, _)| info >> 8 & 7 == 2) {
            self.guest.interruptibility |= INTERRUPTIBILITY_NMI;
        } else if source == TaskSource::Iret {
            self.guest.interruptibility &= !INTERRUPTIBILITY_NMI;
        }
        Reason::TaskSwitch(TaskSwitch { selector: qualification as u16, source, event, length: self.length })
    }

    /// An event whose delivery the exit cut off is put in again; an IRET that faulted has not ended the NMI.
    fn keep_cut_event(&mut self, qualification: u64) {
        let cut = read(CUT_EVENT) as u32;
        let reason = read(EXIT_REASON) as u16;
        if cut >> 31 == 0 {
            if reason == 48 && qualification & 1 << 12 != 0 {
                self.guest.interruptibility |= INTERRUPTIBILITY_NMI;
            }
            return;
        }
        if cut >> 8 & 7 == 2 {
            self.guest.interruptibility &= !INTERRUPTIBILITY_NMI;
        }
        // bit 12 is not part of an event that is put in
        self.event = Some((cut & 0x8000_0FFF, read(CUT_ERROR_CODE) as u32, self.length as u32));
    }

    fn exception(&mut self, qualification: u64) -> Reason {
        let info = read(EXIT_EVENT) as u32;
        let (kind, vector) = (info >> 8 & 7, info & 0xFF);
        if vector == 18 && kind != 2 {
            return Reason::MachineCheck;
        }
        if kind == 2 {
            // NMIs are blocked until the next IRET; the host's handler does that one
            // SAFETY: the host's own NMI gate
            unsafe { asm!("int 2") }
            return Reason::HostInterrupt;
        }
        // #DB and #AC are handed back to the guest: delivering them can loop inside the processor without ever
        // taking an interrupt of the host
        if vector == 1 || vector == 17 {
            if vector == 1 && kind == 3 {
                self.guest.dr6 |= qualification & 0x600F;
            }
            self.event = Some((info & 0x8000_0FFF, read(EXIT_ERROR_CODE) as u32, self.length as u32));
            return Reason::HostInterrupt;
        }
        Reason::Other(0x40 + u64::from(vector))
    }

    fn register(&self, index: u64, registers: &Registers) -> u64 {
        let r = registers;
        match index {
            0 => self.guest.rax,
            1 => r.rcx,
            2 => r.rdx,
            3 => r.rbx,
            4 => self.guest.rsp,
            5 => r.rbp,
            6 => r.rsi,
            7 => r.rdi,
            n => r.r8_to_r15[(n & 7) as usize],
        }
    }

    fn set_register(&mut self, index: u64, value: u64, registers: &mut Registers) {
        let r = registers;
        match index {
            0 => self.guest.rax = value,
            1 => r.rcx = value,
            2 => r.rdx = value,
            3 => r.rbx = value,
            4 => self.guest.rsp = value,
            5 => r.rbp = value,
            6 => r.rsi = value,
            7 => r.rdi = value,
            n => r.r8_to_r15[(n & 7) as usize] = value,
        }
    }

    /// MOV to and from CR0, CR4 and CR8.
    fn control_register(&mut self, qualification: u64, registers: &mut Registers) -> Reason {
        let (number, access, index) = (qualification & 15, qualification >> 4 & 3, qualification >> 8 & 15);
        let mut value = self.register(index, registers);
        let long = self.guest.efer & 1 << 10 != 0 && self.guest.segments[1].rights & 1 << 13 != 0;
        if !long {
            value &= 0xFFFF_FFFF;
        }
        let fine = match (number, access) {
            (0, 0) => match self.write_cr0(value) {
                Some(fine) => fine,
                None => return Reason::Other(28),
            },
            // the only bits that leave are ones the guest may not set
            (4, 0) => {
                value & CR4_HIDDEN == 0 && (value & CR4_PKE == 0 || crate::cpu::features::protection_keys()) && {
                    self.set_cr4(value);
                    true
                }
            }
            (8, 0) => {
                value <= 0xF && {
                    self.tpr = value as u8;
                    true
                }
            }
            (8, 1) => {
                self.set_register(index, self.tpr.into(), registers);
                true
            }
            _ => return Reason::Other(28),
        };
        if fine {
            self.advance(self.length);
        } else {
            self.inject_gp();
        }
        Reason::Handled
    }

    fn inject_gp(&mut self) {
        self.put(Event::Exception { vector: 13, error: Some(0) });
    }

    /// Reached when the guest clears or sets NE, which the CPU keeps set for it. `false`: #GP. `None`: a change the
    /// host cannot carry out (32 bit PAE paging switched on by the same write: its pointers would be missing).
    fn write_cr0(&mut self, value: u64) -> Option<bool> {
        const PE: u64 = 1;
        const NW: u64 = 1 << 29;
        const CD: u64 = 1 << 30;
        const PG: u64 = 1 << 31;
        let (paging, pae) = (value & PG != 0, self.guest.cr4 & 1 << 5 != 0);
        let lme = self.guest.efer & 1 << 8 != 0;
        if value >> 32 != 0 || paging && value & PE == 0 || value & NW != 0 && value & CD == 0 || paging && lme && !pae
        {
            return Some(false);
        }
        let long = lme && paging;
        if paging && pae && !long && self.guest.cr0 & PG == 0 {
            return None;
        }
        self.guest.efer = if long { self.guest.efer | 1 << 10 } else { self.guest.efer & !(1 << 10) };
        self.guest.cr0 = value | CR0_NE | 0x10;
        self.guest.ne = value & CR0_NE != 0;
        Some(true)
    }
}
