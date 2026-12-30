//! The SVM hardware: the control block (VMCB), entering the guest and reading why it left.
//! Offsets are those of the AMD64 manual, volume 2, appendix B.

mod world;

use super::hv::{Event, Hardware, Io, Reason, Registers};
use super::memory::Block;
use crate::cpu;
use core::arch::asm;
use core::arch::x86_64::__cpuid;
use world::svm_enter;

const EFER: u32 = 0xC000_0080;
const VM_CR: u32 = 0xC001_0114;
const VM_HSAVE_PA: u32 = 0xC001_0117;

// control area
const INTERCEPTS_1: usize = 0x0C;
const INTERCEPTS_2: usize = 0x10;
const IO_MAP: usize = 0x40;
const MSR_MAP: usize = 0x48;
const INTERCEPT_EXCEPTIONS: usize = 0x08;
const ASID: usize = 0x58;
const TLB_CONTROL: usize = 0x5C;
const VIRTUAL_INTERRUPTS: usize = 0x60;
const EXIT_CODE: usize = 0x70;
const EXIT_INFO_1: usize = 0x78;
const EXIT_INFO_2: usize = 0x80;
const NESTED_PAGING: usize = 0x90;
const INTERRUPT_SHADOW: usize = 0x68;
const EVENT_INJECTION: usize = 0xA8;
const NESTED_ROOT: usize = 0xB0;
// state save area
const GUEST_EFER: usize = 0x4D0;
const CR0: usize = 0x558;
const DR7: usize = 0x560;
const DR6: usize = 0x568;
const RFLAGS: usize = 0x570;
const RIP: usize = 0x578;
const RSP: usize = 0x5D8;
const SEGMENTS: usize = 0x400; // ES, CS, SS, DS, FS, GS: selector, attributes, limit, base (16 bytes each)
const RAX: usize = 0x5F8;
const PAT: usize = 0x668;
const CR4: usize = 0x548;
const CR3: usize = 0x550;
const CPL: usize = 0x4CB;
const CR2: usize = 0x640;
const EXIT_INT_INFO: usize = 0x88;
const NEXT_RIP: usize = 0xC8;
const INTERCEPTS_CR: usize = 0;
/// Writes of CR8 (bit 16 + 8 of the CR intercept word at the start of the control block).
const INTERCEPT_CR8_WRITE: u32 = 1 << 24;
const INTERCEPTS_1_VINTR: u32 = 1 << 4;
const INTERCEPTS_1_RDPMC: u32 = 1 << 15;
/// RDTSCP (it shows the host's TSC_AUX), WBINVD, RDPRU.
const INTERCEPTS_2_LINUX: u32 = 1 << 7 | 1 << 9 | 1 << 14;
const EFER_SVME: u64 = 1 << 12;

/// MSRs that VMLOAD and VMSAVE swap: the guest may use them without an exit.
const PASSED: [u32; 10] =
    [0x174, 0x175, 0x176, 0xC000_0081, 0xC000_0082, 0xC000_0083, 0xC000_0084, 0xC000_0100, 0xC000_0101, 0xC000_0102];

pub const VMMCALL: [u8; 3] = [0x0F, 0x01, 0xD9];

/// Can this CPU run guests the way `Machine` needs?
pub fn available() -> Result<(), &'static str> {
    let highest = __cpuid(0x8000_0000).eax;
    if highest < 0x8000_000A || __cpuid(0x8000_0001).ecx >> 2 & 1 == 0 {
        return Err("this CPU has no AMD-V");
    }
    if __cpuid(0x8000_000A).edx & 1 == 0 {
        return Err("this CPU has AMD-V without nested paging");
    }
    if cpu::rdmsr(VM_CR) >> 4 & 1 != 0 {
        return Err("AMD-V is switched off in the firmware settings");
    }
    Ok(())
}

/// The control block of a processor in real mode, with every way out of the guest intercepted.
fn reset_block(vmcb: &mut Block, io_map: u64, msr_map: u64, nested_root: u64) {
    // INTR, NMI, SMI, INIT, CPUID, INVD (it would drop the host's unwritten cache lines), HLT, INVLPGA, I/O, MSR,
    // shutdown
    let first = 0xF | 1 << 18 | 1 << 22 | 1 << 24 | 1 << 26 | 1 << 27 | 1 << 28 | 1u32 << 31;
    // VMRUN, VMMCALL, VMLOAD, VMSAVE, STGI, CLGI, SKINIT, MONITOR, MWAIT, XSETBV
    let second = 0x7Fu32 | 1 << 10 | 1 << 11 | 1 << 13;
    // #DB, #AC and #MC: delivering the first two can loop inside the processor without ever taking an interrupt of
    // the host (CVE-2015-8104, CVE-2015-5307), a machine check is the host's
    vmcb.write(INTERCEPT_EXCEPTIONS, 1u32 << 1 | 1 << 17 | 1 << 18);
    vmcb.write(INTERCEPTS_1, first);
    vmcb.write(INTERCEPTS_2, second);
    vmcb.write(IO_MAP, io_map);
    vmcb.write(MSR_MAP, msr_map);
    vmcb.write(ASID, 1u32);
    vmcb.write(VIRTUAL_INTERRUPTS, 1u64 << 24); // the host's interrupt flag rules physical interrupts
    vmcb.write(NESTED_PAGING, 1u64);
    vmcb.write(NESTED_ROOT, nested_root);
    // real mode: segments ES, CS, SS, DS, FS, GS, then GDTR, LDTR, IDTR, TR (selector, attributes, limit)
    for (index, attributes) in [0x93u16, 0x9B, 0x93, 0x93, 0x93, 0x93, 0, 0x82, 0, 0x8B].into_iter().enumerate() {
        vmcb.write(0x400 + index * 16 + 2, attributes);
        vmcb.write(0x400 + index * 16 + 4, 0xFFFFu32);
    }
    vmcb.write(GUEST_EFER, 0x1000u64); // SVME must stay set
    vmcb.write(CR0, 0x10u64);
    vmcb.write(DR6, 0xFFFF_0FF0u64);
    vmcb.write(DR7, 0x400u64);
    vmcb.write(RFLAGS, 2u64);
    vmcb.write(PAT, 0x0007_0406_0007_0406u64);
}

pub struct Svm {
    vmcb: Block,
    host_save: Block,  // VM_HSAVE_PA
    host_extra: Block, // FS, GS, TR and system call registers of the host (vmsave)
    io_map: Block,
    msr_map: Block,
}

impl Svm {
    pub fn new(nested_root: u64) -> Result<Svm, &'static str> {
        let mut io_map = Block::new(3 * 4096)?;
        let mut msr_map = Block::new(2 * 4096)?;
        io_map.bytes().fill(0xFF); // every port leaves the guest
        msr_map.bytes().fill(0xFF); // and every MSR
        let mut vmcb = Block::new(4096)?;
        reset_block(&mut vmcb, io_map.phys(), msr_map.phys(), nested_root);
        Ok(Svm { vmcb, host_save: Block::new(4096)?, host_extra: Block::new(4096)?, io_map, msr_map })
    }

    fn intercept_cr8_writes(&mut self, on: bool) {
        let cr: u32 = self.vmcb.read(INTERCEPTS_CR);
        self.vmcb.write(INTERCEPTS_CR, if on { cr | INTERCEPT_CR8_WRITE } else { cr & !INTERCEPT_CR8_WRITE });
    }

    fn exit(&mut self) -> Reason {
        let (info, address): (u64, u64) = (self.vmcb.read(EXIT_INFO_1), self.vmcb.read(EXIT_INFO_2));
        match self.vmcb.read::<u64>(EXIT_CODE) {
            // #DB and #AC are handed back to the guest and count as an interrupt of the host
            0x41 => {
                self.vmcb.write(EVENT_INJECTION, 1u64 << 31 | 3 << 8 | 1);
                Reason::HostInterrupt
            }
            0x51 => {
                self.vmcb.write(EVENT_INJECTION, 1u64 << 31 | 3 << 8 | 17 | 1 << 11);
                Reason::HostInterrupt
            }
            0x18 => Reason::Cr8Write,
            0x52 => Reason::MachineCheck,
            0x60..=0x62 => Reason::HostInterrupt, // INTR, NMI, SMI
            0x64 => Reason::Window,
            0x72 => Reason::Cpuid,
            0x74 => Reason::Iret,
            0x76 => Reason::CacheDrop,
            0x89 => Reason::CacheFlush,
            0x78 => Reason::Halt,
            // RDPMC, INVLPGA, the virtualisation instructions, RDTSCP, ICEBP, MONITOR, MWAIT, RDPRU
            0x81 => Reason::Hypercall,
            0x6F | 0x7A | 0x80 | 0x82..=0x88 | 0x8A..=0x8C | 0x8E => Reason::Undefined,
            0x7B => Reason::Io(Io {
                port: (info >> 16) as u16,
                bytes: (info >> 4 & 7) as u8,
                input: info & 1 != 0,
                string: info & 0xC != 0,
                next: address,
            }),
            0x7C => Reason::Msr { write: info & 1 != 0 },
            0x7F => Reason::Shutdown,
            0x8D => Reason::Xsetbv,
            0x400 => Reason::MemoryFault { address, error: info, fetch: info & 1 << 4 != 0, walk: info & 1 << 33 != 0 },
            code => Reason::Other(code),
        }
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
}

impl Hardware for Svm {
    fn enter(&mut self, registers: &mut Registers) -> Reason {
        self.vmcb.write(TLB_CONTROL, 1u8); // flush: the thread may come from another CPU
        cpu::wrmsr(EFER, cpu::rdmsr(EFER) | EFER_SVME);
        cpu::wrmsr(VM_HSAVE_PA, self.host_save.phys());
        // With GIF clear and IF set, a host interrupt ends the guest and is taken after STGI.
        // SAFETY: interrupts are off, the control block and the two pages are ours, and `svm_enter` keeps the ABI.
        unsafe {
            asm!("clgi", "sti", options(nostack));
            svm_enter(self.vmcb.phys(), self.host_extra.phys(), registers);
            asm!("cli", "stgi", options(nostack));
        }
        self.exit()
    }

    fn reset(&mut self) {
        let nested_root = self.vmcb.read(NESTED_ROOT);
        self.vmcb.bytes().fill(0);
        reset_block(&mut self.vmcb, self.io_map.phys(), self.msr_map.phys(), nested_root);
        self.msr_map.bytes().fill(0xFF);
    }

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

    fn rax(&self) -> u64 {
        self.vmcb.read(RAX)
    }

    fn set_rax(&mut self, value: u64) {
        self.vmcb.write(RAX, value);
    }

    fn rip_full(&self) -> u64 {
        self.vmcb.read(RIP)
    }

    fn set_instruction(&mut self, rip: u64) {
        self.vmcb.write(RIP, rip);
    }

    fn rsp_full(&self) -> u64 {
        self.vmcb.read(RSP)
    }

    fn set_rsp_full(&mut self, value: u64) {
        self.vmcb.write(RSP, value);
    }

    fn flags(&self) -> u64 {
        self.vmcb.read(RFLAGS)
    }

    fn set_flags(&mut self, value: u64) {
        self.vmcb.write(RFLAGS, value);
    }

    fn descriptor(&self, index: usize) -> (u16, u16, u32, u64) {
        let at = SEGMENTS + index * 16;
        (self.vmcb.read(at), self.vmcb.read(at + 2), self.vmcb.read(at + 4), self.vmcb.read(at + 8))
    }

    fn set_descriptor(&mut self, index: usize, selector: u16, attributes: u16, limit: u32, base: u64) {
        let at = SEGMENTS + index * 16;
        self.vmcb.write(at, selector);
        self.vmcb.write(at + 2, attributes);
        self.vmcb.write(at + 4, limit);
        self.vmcb.write(at + 8, base);
    }

    fn set_segment(&mut self, index: usize, selector: u16) {
        self.vmcb.write(SEGMENTS + index * 16, selector);
        self.vmcb.write(SEGMENTS + index * 16 + 8, (selector as u64) << 4);
    }

    fn cr0(&self) -> u64 {
        self.vmcb.read(CR0)
    }

    fn set_cr0(&mut self, value: u64) {
        self.vmcb.write(CR0, value);
    }

    fn cr3(&self) -> u64 {
        self.vmcb.read(CR3)
    }

    fn set_cr3(&mut self, value: u64) {
        self.vmcb.write(CR3, value);
    }

    fn cr4(&self) -> u64 {
        self.vmcb.read(CR4)
    }

    fn set_cr4(&mut self, value: u64) {
        self.vmcb.write(CR4, value);
    }

    fn set_cr2(&mut self, address: u64) {
        self.vmcb.write(CR2, address);
    }

    fn efer(&self) -> u64 {
        self.vmcb.read::<u64>(GUEST_EFER) & !EFER_SVME
    }

    fn set_efer(&mut self, value: u64) {
        self.vmcb.write(GUEST_EFER, value | EFER_SVME); // SVME must stay set
    }

    fn pat(&self) -> u64 {
        self.vmcb.read(PAT)
    }

    fn set_pat(&mut self, value: u64) {
        self.vmcb.write(PAT, value);
    }

    fn cpl(&self) -> u8 {
        self.vmcb.read(CPL)
    }

    fn set_cpl(&mut self, level: u8) {
        self.vmcb.write(CPL, level);
    }

    fn shadow(&self) -> bool {
        self.vmcb.read::<u64>(INTERRUPT_SHADOW) & 1 != 0
    }

    fn end_shadow(&mut self) {
        self.vmcb.write(INTERRUPT_SHADOW, 0u64);
    }

    fn pending(&self) -> bool {
        self.vmcb.read::<u64>(EVENT_INJECTION) >> 31 & 1 != 0
    }

    fn put(&mut self, event: Event) {
        let value = match event {
            Event::Interrupt(vector) => vector.into(),
            Event::Nmi => 2 << 8 | 2,
            Event::Exception { vector, error } => {
                let code = error.map_or(0, |e| 1 << 11 | u64::from(e) << 32);
                3 << 8 | u64::from(vector) | code
            }
        };
        self.vmcb.write(EVENT_INJECTION, 1u64 << 31 | value);
    }

    fn redeliver(&mut self) {
        let cut: u64 = self.vmcb.read(EXIT_INT_INFO);
        if cut >> 31 & 1 != 0 && !self.pending() {
            self.vmcb.write(EVENT_INJECTION, cut);
        }
    }

    fn advance(&mut self, length: u64) {
        let rip = self.rip_full();
        let next: u64 = self.vmcb.read(NEXT_RIP);
        let known = next.wrapping_sub(rip).wrapping_sub(1) < 15;
        self.set_instruction(if known { next } else { rip.wrapping_add(length) });
        self.end_shadow();
    }

    fn sees_iret(&self) -> bool {
        true
    }

    fn watch_iret(&mut self, on: bool) {
        let bits: u32 = self.vmcb.read(INTERCEPTS_1);
        self.vmcb.write(INTERCEPTS_1, if on { bits | 1 << 20 } else { bits & !(1 << 20) });
    }

    fn want_window(&mut self) {
        // priority 15, V_IGN_TPR
        self.window(1 << 20 | 0xF << 16);
    }

    // A window at the priority of the interrupt would open at once on QEMU 11.1, over and over.
    fn watch_task_priority(&mut self) {
        self.close_window();
        self.intercept_cr8_writes(true);
    }

    fn close_window(&mut self) {
        let tpr = u64::from(self.task_class());
        self.vmcb.write(VIRTUAL_INTERRUPTS, 1u64 << 24 | tpr);
        let first: u32 = self.vmcb.read(INTERCEPTS_1);
        self.vmcb.write(INTERCEPTS_1, first & !INTERCEPTS_1_VINTR);
        self.intercept_cr8_writes(false);
    }

    fn task_class(&self) -> u8 {
        self.vmcb.read::<u8>(VIRTUAL_INTERRUPTS) & 0xF
    }

    fn set_task_class(&mut self, class: u8) {
        self.vmcb.write(VIRTUAL_INTERRUPTS, class & 0xF);
    }

    // the host keeps track itself (`Vcpu::nmi_blocked`)
    fn in_nmi(&self) -> bool {
        false
    }

    fn takes_nmi(&self) -> bool {
        !self.pending() && !self.shadow()
    }

    // NMIs are tracked by watching the IRET instead
    fn want_nmi_window(&mut self) {}

    fn blocks_nmi(&self) -> bool {
        false
    }
}
