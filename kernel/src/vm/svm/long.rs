//! What a 64-bit guest needs of the control block beyond the real mode machine.

use super::*;

/// Writes of CR8 (bit 16 + 8 of the CR intercept word at the start of the control block).
const INTERCEPT_CR8_WRITE: u32 = 1 << 24;
const INTERCEPTS_CR: usize = 0;
const INTERCEPTS_1_VINTR: u32 = 1 << 4;
const INTERCEPTS_1_RDPMC: u32 = 1 << 15;
/// RDTSCP (it shows the host's TSC_AUX), WBINVD, RDPRU.
const INTERCEPTS_2_LINUX: u32 = 1 << 7 | 1 << 9 | 1 << 14;
const EXIT_INT_INFO: usize = 0x88;
const NEXT_RIP: usize = 0xC8;
const CR4: usize = 0x548;
const CR3: usize = 0x550;
const CPL: usize = 0x4CB;
const CR2: usize = 0x640;

/// MSRs that VMLOAD and VMSAVE swap: the guest may use them without an exit.
const PASSED: [u32; 10] =
    [0x174, 0x175, 0x176, 0xC000_0081, 0xC000_0082, 0xC000_0083, 0xC000_0084, 0xC000_0100, 0xC000_0101, 0xC000_0102];

impl Control {
    /// Puts the guest into 64-bit mode with the identity tables at `cr3` and the boot GDT at `gdt`.
    pub fn long_mode(&mut self, cr3: u64, gdt: u64) {
        self.whole_machine();
        self.set_descriptor(1, 0x10, 0xA9B, u32::MAX, 0);
        for data in [0, 2, 3, 4, 5] {
            self.set_descriptor(data, 0x18, 0xC93, u32::MAX, 0);
        }
        self.set_descriptor(6, 0, 0, 0x1F, gdt);
        self.set_descriptor(8, 0, 0, 0, 0);
        self.vmcb.write(CR4, 0x20u64); // PAE
        self.vmcb.write(CR3, cr3);
        self.vmcb.write(CR0, 0x8000_0031u64); // PG NE ET PE
        self.vmcb.write(GUEST_EFER, 0x1500u64); // SVME LMA LME
        self.vmcb.write(CPL, 0u8);
    }

    /// The state of a processor out of reset: real mode, at 16 bytes below 4 GiB.
    pub fn reset_vector(&mut self) {
        self.whole_machine();
        self.set_descriptor(1, 0xF000, 0x9B, 0xFFFF, 0xFFFF_0000);
        self.set_instruction(0xFFF0);
    }

    /// The state of a processor after a start-up message: real mode at `vector` * 4096.
    pub fn start_up(&mut self, vector: u8) {
        self.whole_machine();
        self.set_descriptor(1, u16::from(vector) << 8, 0x9B, 0xFFFF, u64::from(vector) << 12);
        self.set_instruction(0);
    }

    /// Does no event wait for the next entry already, and may an NMI be put there?
    pub fn takes_nmi(&self) -> bool {
        self.vmcb.read::<u64>(EVENT_INJECTION) >> 31 & 1 == 0 && self.vmcb.read::<u64>(INTERRUPT_SHADOW) & 1 == 0
    }

    pub fn inject_nmi(&mut self) {
        self.vmcb.write(EVENT_INJECTION, 1u64 << 31 | 2 << 8 | 2);
    }

    /// What a guest with an operating system of its own needs, however it starts.
    fn whole_machine(&mut self) {
        let first: u32 = self.vmcb.read(INTERCEPTS_1);
        let second: u32 = self.vmcb.read(INTERCEPTS_2);
        self.vmcb.write(INTERCEPTS_1, first | INTERCEPTS_1_RDPMC);
        self.vmcb.write(INTERCEPTS_2, second | INTERCEPTS_2_LINUX);
        for msr in PASSED {
            // two bits per MSR (read, write); the second 2 KiB cover 0xC0000000 on
            let base = if msr >= 0xC000_0000 { 0x800 } else { 0 };
            let bit = (msr & 0x1FFF) as usize * 2;
            self.msr_map.bytes()[base + bit / 8] &= !(3 << (bit % 8));
        }
    }

    /// The address a page fault is reported at.
    pub fn set_cr2(&mut self, address: u64) {
        self.vmcb.write(CR2, address);
    }

    pub fn efer(&self) -> u64 {
        self.vmcb.read(GUEST_EFER)
    }

    pub fn set_efer(&mut self, value: u64) {
        self.vmcb.write(GUEST_EFER, value);
    }

    /// The guest's page attribute table (used with nested paging).
    pub fn pat(&self) -> u64 {
        self.vmcb.read(PAT)
    }

    pub fn set_pat(&mut self, value: u64) {
        self.vmcb.write(PAT, value);
    }

    /// The two information words of the last exit.
    pub fn exit_info(&self) -> (u64, u64) {
        (self.vmcb.read(EXIT_INFO_1), self.vmcb.read(EXIT_INFO_2))
    }

    /// Goes behind the instruction that stopped the guest: where the processor says it ends, else `length` bytes on.
    pub fn advance(&mut self, length: u64) {
        let rip = self.rip_full();
        let next: u64 = self.vmcb.read(NEXT_RIP);
        let known = next.wrapping_sub(rip).wrapping_sub(1) < 15;
        self.set_instruction(if known { next } else { rip.wrapping_add(length) });
        self.vmcb.write(INTERRUPT_SHADOW, 0u64);
    }

    /// Raises an exception in the guest at its next entry (RIP stays on the instruction).
    pub fn inject_exception(&mut self, vector: u8, error: Option<u32>) {
        let code = error.map_or(0, |e| 1 << 11 | u64::from(e) << 32);
        self.vmcb.write(EVENT_INJECTION, 1u64 << 31 | 3 << 8 | u64::from(vector) | code);
    }

    /// An event whose delivery the exit cut off is delivered again.
    pub fn redeliver(&mut self) {
        let pending: u64 = self.vmcb.read(EXIT_INT_INFO);
        let queued: u64 = self.vmcb.read(EVENT_INJECTION);
        if pending >> 31 & 1 != 0 && queued >> 31 & 1 == 0 {
            self.vmcb.write(EVENT_INJECTION, pending);
        }
    }

    /// Leave the guest as soon as it can take an interrupt (a virtual interrupt that is intercepted).
    pub fn want_window(&mut self) {
        // priority 15, V_IGN_TPR
        self.window(1 << 20 | 0xF << 16);
    }

    /// Only the task priority holds an interrupt back: the host carries out the next CR8 write and looks again. A
    /// window at the priority of the interrupt would open at once on QEMU 11.1, over and over.
    pub fn watch_task_priority(&mut self) {
        self.close_window();
        self.intercept_cr8_writes(true);
    }

    fn intercept_cr8_writes(&mut self, on: bool) {
        let cr: u32 = self.vmcb.read(INTERCEPTS_CR);
        self.vmcb.write(INTERCEPTS_CR, if on { cr | INTERCEPT_CR8_WRITE } else { cr & !INTERCEPT_CR8_WRITE });
    }

    fn window(&mut self, priority: u64) {
        // V_IRQ; V_INTR_MASKING and the guest's task priority (V_TPR) stay
        let tpr = u64::from(self.task_class());
        self.vmcb.write(VIRTUAL_INTERRUPTS, 1u64 << 24 | 1 << 8 | priority | tpr);
        let first: u32 = self.vmcb.read(INTERCEPTS_1);
        self.vmcb.write(INTERCEPTS_1, first | INTERCEPTS_1_VINTR);
        // while a window is wanted, the host carries out CR8 writes: it looks again itself, and QEMU 11.1 asserts on
        // one that would open the window (helper_write_crN without the big lock)
        self.intercept_cr8_writes(true);
    }

    /// The guest's CR8.
    pub fn task_class(&self) -> u8 {
        self.vmcb.read::<u8>(VIRTUAL_INTERRUPTS) & 0xF
    }

    pub fn set_task_class(&mut self, class: u8) {
        self.vmcb.write(VIRTUAL_INTERRUPTS, class & 0xF);
    }

    pub fn cr3(&self) -> u64 {
        self.vmcb.read(CR3)
    }

    pub fn cr4(&self) -> u64 {
        self.vmcb.read(CR4)
    }

    pub fn cpl(&self) -> u8 {
        self.vmcb.read(CPL)
    }

    pub fn rax(&self) -> u64 {
        self.vmcb.read(RAX)
    }

    pub fn set_rax(&mut self, value: u64) {
        self.vmcb.write(RAX, value);
    }

    /// The instruction was carried out by the host: no interrupt shadow stays.
    pub fn end_shadow(&mut self) {
        self.vmcb.write(INTERRUPT_SHADOW, 0u64);
    }

    pub fn xcr0(&self) -> u64 {
        self.guest_xcr0
    }

    /// The caller checks that the host's XCR0 has all of `value`.
    pub fn set_xcr0(&mut self, value: u64) {
        self.guest_xcr0 = value;
    }

    pub fn close_window(&mut self) {
        let tpr = u64::from(self.task_class());
        self.vmcb.write(VIRTUAL_INTERRUPTS, 1u64 << 24 | tpr);
        let first: u32 = self.vmcb.read(INTERCEPTS_1);
        self.vmcb.write(INTERCEPTS_1, first & !INTERCEPTS_1_VINTR);
        self.intercept_cr8_writes(false);
    }
}
