//! The VT-x hardware: the VMCS, EPT and unrestricted guest (Intel SDM volume 3, chapters 25 to 30). The guest's state
//! is kept in `Guest` and every entry does VMXON, loads the VMCS, launches it and leaves VMX again, so that a thread
//! may move to another CPU between two entries and nothing of VT-x stays behind.

mod caps;
mod entry;
mod exit;
mod fields;
mod guest;

use super::hv::{Event, Hardware, Reason, Registers};
use super::memory::Block;
use caps::{Controls, ENTRY_LONG_MODE, INTERRUPT_WINDOW, NMI_WINDOW, RDPMC, write};
use fields::*;
use guest::{CR0_NE, CR4_HIDDEN, CR4_VMXE, Guest, UNUSABLE};

/// An EPT entry that maps a page: read, write, execute, write-back.
pub const LEAF: u64 = 7 | 6 << 3;
pub const VMCALL: [u8; 3] = [0x0F, 0x01, 0xC1];

const CS: usize = 1;
const TR: usize = 9;
/// Interruptibility: blocking by STI, by MOV SS, by NMI.
const BY_STI_OR_MOV: u32 = 3;
const BY_NMI: u32 = 1 << 3;

/// MSRs the guest reads and writes without an exit once it has an operating system of its own: SYSENTER and FS and GS
/// bases are in the VMCS, the others are swapped around the entry.
const PASSED: [u32; 10] =
    [0x174, 0x175, 0x176, 0xC000_0081, 0xC000_0082, 0xC000_0083, 0xC000_0084, 0xC000_0100, 0xC000_0101, 0xC000_0102];

/// Whether guests under VT-x may use TPAUSE, UMONITOR and UMWAIT.
pub fn user_wait() -> bool {
    caps::user_wait()
}

pub fn available() -> Result<(), &'static str> {
    caps::controls().map(|_| ())
}

/// The twelve attribute bits of `Hardware` as VT-x has them, and back.
fn rights(attributes: u16) -> u32 {
    u32::from(attributes & 0xFF) | u32::from(attributes & 0xF00) << 4
}

fn attributes(rights: u32) -> u16 {
    let value = (rights & 0xFF | rights >> 4 & 0xF00) as u16;
    if rights & UNUSABLE != 0 { value & !0x80 } else { value }
}

pub struct Vmx {
    controls: Controls,
    vmxon: Block,
    vmcs: Block,
    io_bitmaps: Block, // A and B
    msr_bitmap: Block,
    eptp: u64,
    guest: Guest,
    /// The event for the next entry: information, error code, instruction length.
    event: Option<(u32, u32, u32)>,
    /// The instruction length of the last exit.
    length: u64,
    tpr: u8,
    window: bool,
    iret: bool,
    nmi_window: bool,
    whole: bool,
}

impl Vmx {
    pub fn new(nested_root: u64) -> Result<Vmx, &'static str> {
        let controls = caps::controls()?;
        let mut vmxon = Block::new(4096)?;
        let mut vmcs = Block::new(4096)?;
        vmxon.write(0, controls.revision);
        vmcs.write(0, controls.revision);
        let mut io_bitmaps = Block::new(2 * 4096)?;
        let mut msr_bitmap = Block::new(4096)?;
        io_bitmaps.bytes().fill(0xFF); // every port leaves the guest
        msr_bitmap.bytes().fill(0xFF); // and every MSR
        Ok(Vmx {
            controls,
            vmxon,
            vmcs,
            io_bitmaps,
            msr_bitmap,
            eptp: nested_root | 3 << 3 | 6, // four levels, write-back
            guest: Guest::reset(),
            event: None,
            length: 0,
            tpr: 0,
            window: false,
            iret: false,
            nmi_window: false,
            whole: false,
        })
    }

    /// The control fields of the current VMCS.
    fn store_controls(&self) {
        let c = &self.controls;
        let mut primary = c.primary;
        for (on, bit) in [(self.window || self.iret, INTERRUPT_WINDOW), (self.nmi_window, NMI_WINDOW)] {
            primary = if on { primary | bit } else { primary & !bit };
        }
        if self.whole {
            primary |= RDPMC;
        }
        let long = self.guest.efer & 1 << 10 != 0;
        let entry = if long { c.entry | ENTRY_LONG_MODE } else { c.entry & !ENTRY_LONG_MODE };
        let (event, error, length) = self.event.unwrap_or_default();
        for (field, value) in [
            (PIN_CONTROLS, c.pin.into()),
            (PRIMARY_CONTROLS, primary.into()),
            (SECONDARY_CONTROLS, c.secondary.into()),
            (EXIT_CONTROLS, c.exit.into()),
            (ENTRY_CONTROLS, entry.into()),
            // #DB, #AC (see `exit`) and #MC, which is the host's
            (EXCEPTION_BITMAP, 1 << 1 | 1 << 17 | 1 << 18),
            (PAGE_FAULT_MASK, 0),
            (PAGE_FAULT_MATCH, 0),
            (CR3_TARGET_COUNT, 0),
            (EXIT_MSR_STORE_COUNT, 0),
            (EXIT_MSR_LOAD_COUNT, 0),
            (ENTRY_MSR_LOAD_COUNT, 0),
            (ENTRY_EVENT, event.into()),
            (ENTRY_ERROR_CODE, error.into()),
            (ENTRY_LENGTH, length.into()),
            (IO_BITMAP_A, self.io_bitmaps.phys()),
            (IO_BITMAP_B, self.io_bitmaps.phys() + 4096),
            (MSR_BITMAP, self.msr_bitmap.phys()),
            (EPT_POINTER, self.eptp),
            (CR0_MASK, CR0_NE),
            (CR4_MASK, CR4_HIDDEN),
        ] {
            write(field, value);
        }
        // A backstop beside the host's own timer interrupt, which leaves the guest whatever its IF says: the guest has
        // at most 10 ms per entry. Bochs (3.1) needs it: there a guest entered with IF clear keeps host interrupts out.
        if let Some(shift) = c.preemption {
            let ticks = (crate::cpu::tsc_per_second() / 100) >> shift;
            write(PREEMPTION_TIMER_VALUE, ticks.clamp(1, u32::MAX.into()));
        }
    }
}

impl Hardware for Vmx {
    fn enter(&mut self, registers: &mut Registers) -> Reason {
        let (vmxon, vmcs) = (self.vmxon.phys(), self.vmcs.phys());
        let run = caps::in_root(vmxon, || {
            if !caps::load_vmcs(vmcs) {
                return Reason::Other(u64::MAX);
            }
            caps::invept(self.controls.invept, self.eptp);
            self.store_controls();
            self.guest.store();
            if self.controls.flush_l1d {
                caps::flush_l1d();
            }
            let reason = if entry::launch(&mut self.guest, registers) {
                self.event = None;
                self.guest.load();
                self.exit(registers)
            } else {
                Reason::Other(u64::MAX)
            };
            caps::clear_vmcs(vmcs);
            reason
        });
        run.unwrap_or_else(|| {
            crate::println!("[VT-x: the CPU refused VMXON]");
            Reason::Other(u64::MAX)
        })
    }

    fn reset(&mut self) {
        self.guest = Guest::reset();
        (self.event, self.length, self.tpr, self.whole) = (None, 0, 0, false);
        (self.window, self.iret, self.nmi_window) = (false, false, false);
        self.msr_bitmap.bytes().fill(0xFF);
    }

    fn whole_machine(&mut self) {
        self.whole = true;
        for msr in PASSED {
            // one bit per MSR: reads of 0.., reads of 0xC0000000.., then writes of both, 1 KiB each
            let base = if msr >= 0xC000_0000 { 1024 } else { 0 };
            let bit = (msr & 0x1FFF) as usize;
            for at in [base + bit / 8, 2048 + base + bit / 8] {
                self.msr_bitmap.bytes()[at] &= !(1 << (bit % 8));
            }
        }
    }

    fn rax(&self) -> u64 {
        self.guest.rax
    }

    fn set_rax(&mut self, value: u64) {
        self.guest.rax = value;
    }

    fn rip_full(&self) -> u64 {
        self.guest.rip
    }

    fn set_instruction(&mut self, rip: u64) {
        self.guest.rip = rip;
    }

    fn rsp_full(&self) -> u64 {
        self.guest.rsp
    }

    fn set_rsp_full(&mut self, value: u64) {
        self.guest.rsp = value;
    }

    fn flags(&self) -> u64 {
        self.guest.rflags
    }

    // The CPU refuses to enter with reserved bits. VM stays as it is: only a task switch (`load_task_state`) and the
    // guest's own IRET change it, and a virtual 8086 task's segments fit no other mode.
    fn set_flags(&mut self, value: u64) {
        self.guest.rflags = value & 0x3D_7FD5 | self.guest.rflags & 1 << 17 | 2;
    }

    fn descriptor(&self, index: usize) -> (u16, u16, u32, u64) {
        let s = &self.guest.segments[index];
        (s.selector, attributes(s.rights), s.limit, s.base)
    }

    fn set_descriptor(&mut self, index: usize, selector: u16, attributes: u16, limit: u32, base: u64) {
        let mut value = rights(attributes);
        if attributes & 0x80 == 0 && index != CS && index != TR {
            value |= UNUSABLE;
        } else if index < 6 && value & 0x10 != 0 {
            value |= 1; // the CPU refuses a loaded segment that is not marked accessed
        }
        self.guest.segments[index] = guest::Segment { selector, rights: value, limit, base };
    }

    fn set_segment(&mut self, index: usize, selector: u16) {
        let s = &mut self.guest.segments[index];
        (s.selector, s.base) = (selector, u64::from(selector) << 4);
        if s.rights & UNUSABLE != 0 {
            (s.rights, s.limit) = (0x93, 0xFFFF);
        }
    }

    fn cr0(&self) -> u64 {
        if self.guest.ne { self.guest.cr0 } else { self.guest.cr0 & !CR0_NE }
    }

    fn set_cr0(&mut self, value: u64) {
        self.guest.cr0 = value | CR0_NE;
        self.guest.ne = value & CR0_NE != 0;
    }

    fn cr3(&self) -> u64 {
        self.guest.cr3
    }

    fn set_cr3(&mut self, value: u64) {
        self.guest.cr3 = value;
    }

    fn cr4(&self) -> u64 {
        self.guest.cr4 & !CR4_HIDDEN
    }

    fn set_cr4(&mut self, value: u64) {
        self.guest.cr4 = value & !CR4_HIDDEN | CR4_VMXE;
    }

    fn set_cr2(&mut self, address: u64) {
        self.guest.cr2 = address;
    }

    fn efer(&self) -> u64 {
        self.guest.efer
    }

    fn set_efer(&mut self, value: u64) {
        self.guest.efer = value;
    }

    fn pat(&self) -> u64 {
        self.guest.pat
    }

    fn set_pat(&mut self, value: u64) {
        self.guest.pat = value;
    }

    // the privilege level is that of SS
    fn cpl(&self) -> u8 {
        (self.guest.segments[2].rights >> 5 & 3) as u8
    }

    fn set_cpl(&mut self, level: u8) {
        let ss = &mut self.guest.segments[2];
        ss.rights = ss.rights & !(3 << 5) | u32::from(level & 3) << 5;
    }

    fn load_task_state(&mut self, flags: u64, pdpte: Option<[u64; 4]>, trap: bool) {
        self.guest.rflags = flags;
        if let Some(entries) = pdpte {
            self.guest.pdpte = entries;
        }
        self.guest.dr7 &= !0x155; // the local breakpoint enables belong to the old task
        self.guest.dr6 |= u64::from(trap) << 15;
        self.guest.interruptibility &= !BY_STI_OR_MOV;
    }

    fn shadow(&self) -> bool {
        self.guest.interruptibility & BY_STI_OR_MOV != 0
    }

    fn end_shadow(&mut self) {
        self.guest.interruptibility &= !BY_STI_OR_MOV;
    }

    fn pending(&self) -> bool {
        self.event.is_some()
    }

    fn put(&mut self, event: Event) {
        let (value, error) = match event {
            Event::Interrupt(vector) => {
                // the CPU enters only with interrupts on (`inject_forced` stands before an IRET, which sets them anew)
                self.guest.rflags |= 1 << 9;
                self.end_shadow();
                (u32::from(vector), None)
            }
            Event::Nmi => (2 << 8 | 2, None),
            // there are no error codes in real mode
            Event::Exception { vector, error } => {
                (3 << 8 | u32::from(vector), error.filter(|_| self.guest.cr0 & 1 != 0))
            }
        };
        let code = if error.is_some() { 1 << 11 } else { 0 };
        self.event = Some((1 << 31 | value | code, error.unwrap_or(0), 0));
    }

    // done with the exit that cut it off
    fn redeliver(&mut self) {}

    fn advance(&mut self, length: u64) {
        let known = self.length.wrapping_sub(1) < 15;
        self.guest.rip = self.guest.rip.wrapping_add(if known { self.length } else { length });
        self.end_shadow();
    }

    // VT-x has no exit for IRET: the window opens after it at the latest
    fn sees_iret(&self) -> bool {
        false
    }

    fn watch_iret(&mut self, on: bool) {
        self.iret = on;
    }

    fn want_window(&mut self) {
        self.window = true;
    }

    fn close_window(&mut self) {
        self.window = false;
    }

    // every write of CR8 leaves the guest anyway
    fn watch_task_priority(&mut self) {
        self.close_window();
    }

    fn task_class(&self) -> u8 {
        self.tpr
    }

    fn set_task_class(&mut self, class: u8) {
        self.tpr = class & 0xF;
    }

    fn in_nmi(&self) -> bool {
        self.guest.interruptibility & BY_NMI != 0
    }

    fn takes_nmi(&self) -> bool {
        self.event.is_none() && self.guest.interruptibility & (BY_STI_OR_MOV | BY_NMI) == 0
    }

    fn want_nmi_window(&mut self) {
        self.nmi_window = true;
    }

    fn blocks_nmi(&self) -> bool {
        true
    }
}
