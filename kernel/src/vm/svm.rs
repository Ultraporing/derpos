//! The SVM hardware: the control block (VMCB), entering the guest and reading why it left.
//! Offsets are those of the AMD64 manual, volume 2, appendix B.

mod long;

use super::Exit;
use super::memory::Block;
use crate::cpu;
use core::arch::x86_64::__cpuid;
use core::arch::{asm, global_asm};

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

/// The registers that the VMCB does not hold, in the order `svm_enter` uses.
#[derive(Default)]
#[repr(C)]
pub struct Registers {
    pub rbx: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub rbp: u64,
    pub r8_to_r15: [u64; 8],
}

// rdi: guest VMCB, rsi: page for the host's extra state, rdx: Registers
global_asm!(
    ".global svm_enter",
    "svm_enter:",
    "push rbx",
    "push rbp",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "push rdx",
    "push rsi",
    "push rdi",
    "mov rax, rdx",
    "mov rbx, [rax]",
    "mov rcx, [rax + 8]",
    "mov rdx, [rax + 16]",
    "mov rsi, [rax + 24]",
    "mov rdi, [rax + 32]",
    "mov rbp, [rax + 40]",
    "mov r8, [rax + 48]",
    "mov r9, [rax + 56]",
    "mov r10, [rax + 64]",
    "mov r11, [rax + 72]",
    "mov r12, [rax + 80]",
    "mov r13, [rax + 88]",
    "mov r14, [rax + 96]",
    "mov r15, [rax + 104]",
    "mov rax, [rsp + 8]",
    "vmsave rax",
    "mov rax, [rsp]",
    "vmload rax",
    "vmrun rax",
    "vmsave rax",
    "mov rax, [rsp + 8]",
    "vmload rax",
    "mov rax, [rsp + 16]",
    "mov [rax], rbx",
    "mov [rax + 8], rcx",
    "mov [rax + 16], rdx",
    "mov [rax + 24], rsi",
    "mov [rax + 32], rdi",
    "mov [rax + 40], rbp",
    "mov [rax + 48], r8",
    "mov [rax + 56], r9",
    "mov [rax + 64], r10",
    "mov [rax + 72], r11",
    "mov [rax + 80], r12",
    "mov [rax + 88], r13",
    "mov [rax + 96], r14",
    "mov [rax + 104], r15",
    "add rsp, 24",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbp",
    "pop rbx",
    "ret",
);

unsafe extern "sysv64" {
    fn svm_enter(vmcb: u64, host: u64, registers: *mut Registers);
}

/// Saves the vector registers into `save` and loads those in `load` (both XSAVE areas of `cpu::xsave_size` bytes,
/// 64-byte aligned, or FXSAVE areas). Interrupts must be off.
fn vector_swap(save: u64, load: u64) {
    let mask = cpu::xsave_mask();
    // SAFETY: both addresses are page aligned blocks of at least the XSAVE size; the load area was written by the same
    // instruction (or initialised with an empty header), so XRSTOR cannot fault on reserved bits.
    unsafe {
        if mask != 0 {
            let (lo, hi) = (mask as u32, (mask >> 32) as u32);
            asm!("xsave64 [{}]", in(reg) save, in("eax") lo, in("edx") hi, options(nostack));
            forget_x87_pointers(save);
            asm!("xrstor64 [{}]", in(reg) load, in("eax") lo, in("edx") hi, options(nostack));
        } else {
            asm!("fxsave64 [{}]", in(reg) save, options(nostack));
            forget_x87_pointers(save);
            asm!("fxrstor64 [{}]", in(reg) load, options(nostack));
        }
    }
}

/// AMD processors restore the last x87 instruction and data address only while an exception is pending: without
/// this, the other side would read the addresses of the one before. `scratch` is any readable memory.
///
/// # Safety
/// `scratch` points to 4 readable bytes, and the x87 state is saved (it is changed).
unsafe fn forget_x87_pointers(scratch: u64) {
    // SAFETY: the caller's promise; the state is loaded anew right after.
    unsafe { asm!("fnclex", "emms", "fild dword ptr [{}]", in(reg) scratch, options(nostack, readonly)) }
}

/// Exchanges DR0-DR3 with `other`. Interrupts must be off.
fn debug_swap(other: &mut [u64; 4]) {
    macro_rules! swap {
        ($register:literal, $value:expr) => {
            // SAFETY: a move to or from a debug address register in ring 0; a breakpoint acts only as DR7 enables it,
            // and the values are the ones the CPU held before.
            unsafe {
                let old: u64;
                asm!(concat!("mov {}, ", $register), out(reg) old, options(nostack, preserves_flags));
                asm!(concat!("mov ", $register, ", {}"), in(reg) $value, options(nostack, preserves_flags));
                $value = old;
            }
        };
    }
    swap!("dr0", other[0]);
    swap!("dr1", other[1]);
    swap!("dr2", other[2]);
    swap!("dr3", other[3]);
}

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

pub struct Control {
    vmcb: Block,
    host_save: Block,  // VM_HSAVE_PA
    host_extra: Block, // FS, GS, TR and system call registers of the host (vmsave)
    // VMRUN does not swap x87, SSE and AVX registers: the guest would see (and change) those of the host thread that
    // runs it. `enter` saves the host's into `host_fpu` and loads the guest's own from `guest_fpu`, and back.
    host_fpu: Block,
    guest_fpu: Block,
    // DR0-DR3 are not swapped by VMRUN either (DR6 and DR7 are in the VMCB); `run_raw` keeps the guest's here
    guest_dr: [u64; 4],
    _io_map: Block,
    msr_map: Block,
}

impl Control {
    pub fn new(nested_root: u64) -> Result<Control, &'static str> {
        let mut io_map = Block::new(3 * 4096)?;
        let mut msr_map = Block::new(2 * 4096)?;
        io_map.bytes().fill(0xFF); // every port leaves the guest
        msr_map.bytes().fill(0xFF); // and every MSR
        let mut vmcb = Block::new(4096)?;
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
        vmcb.write(IO_MAP, io_map.phys());
        vmcb.write(MSR_MAP, msr_map.phys());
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
        let fpu_bytes = cpu::xsave_size().max(512).next_multiple_of(4096);
        let mut guest_fpu = Block::new(fpu_bytes)?;
        // the state of a reset machine; XSTATE_BV (XSAVE header) stays 0, which loads the initial value of the rest
        guest_fpu.write(0, 0x037Fu16);
        guest_fpu.write(24, 0x1F80u32);
        Ok(Control {
            vmcb,
            host_save: Block::new(4096)?,
            host_extra: Block::new(4096)?,
            host_fpu: Block::new(fpu_bytes)?,
            guest_fpu,
            guest_dr: [0; 4],
            _io_map: io_map,
            msr_map,
        })
    }

    pub fn set_instruction(&mut self, rip: u64) {
        self.vmcb.write(RIP, rip);
    }

    /// Can the guest take an interrupt now (IF set, not right after STI or a stack segment load)?
    pub fn interrupts_enabled(&self) -> bool {
        self.rflags() & 1 << 9 != 0 && self.vmcb.read::<u64>(INTERRUPT_SHADOW) & 1 == 0
    }

    /// The guest's interrupt flag alone (a pending shadow of STI does not count).
    pub fn interrupt_flag(&self) -> bool {
        self.rflags() & 1 << 9 != 0
    }

    /// The guest was halted and is let go: no interrupt shadow keeps an interrupt out.
    pub fn wake(&mut self) {
        self.vmcb.write(INTERRUPT_SHADOW, 0u64);
    }

    /// Puts the external interrupt `vector` into the guest at its next entry, if it can take one now.
    pub fn inject(&mut self, vector: u8) -> bool {
        if !self.ready() {
            return false;
        }
        self.vmcb.write(EVENT_INJECTION, 1u64 << 31 | vector as u64);
        true
    }

    /// Can the guest take an interrupt now, and does none wait for its next entry already?
    pub fn ready(&self) -> bool {
        self.interrupts_enabled() && self.vmcb.read::<u64>(EVENT_INJECTION) >> 31 & 1 == 0
    }

    /// Leave the guest after its next IRET (to deliver the next waiting timer interrupt at once).
    pub fn watch_iret(&mut self, on: bool) {
        let bits: u32 = self.vmcb.read(INTERCEPTS_1);
        self.vmcb.write(INTERCEPTS_1, if on { bits | 1 << 20 } else { bits & !(1 << 20) });
    }

    /// Is the guest in protected mode (a DOS extender switched it on)?
    pub fn protected(&self) -> bool {
        self.vmcb.read::<u64>(CR0) & 1 != 0
    }

    /// Goes behind the 2 byte instruction (CPUID, RDMSR, WRMSR) that stopped the guest.
    pub fn skip(&mut self) {
        let rip: u64 = self.vmcb.read(RIP);
        self.vmcb.write(RIP, rip + 2);
    }

    pub fn eax(&self) -> u32 {
        self.vmcb.read::<u64>(RAX) as u32
    }

    pub fn set_eax(&mut self, value: u32) {
        self.vmcb.write(RAX, value as u64);
    }

    /// Like `inject`, but also while the interrupt flag is clear: for the moment right before an IRET.
    pub fn inject_forced(&mut self, vector: u8) -> bool {
        if self.vmcb.read::<u64>(EVENT_INJECTION) >> 31 & 1 != 0 {
            return false;
        }
        self.vmcb.write(EVENT_INJECTION, 1u64 << 31 | vector as u64);
        true
    }

    // ---- protected mode (the DPMI host) ----

    /// Segment register `index` as the guest's CPU holds it: (selector, attributes, limit, base).
    pub fn descriptor(&self, index: usize) -> (u16, u16, u32, u64) {
        let at = SEGMENTS + index * 16;
        (self.vmcb.read(at), self.vmcb.read(at + 2), self.vmcb.read(at + 4), self.vmcb.read(at + 8))
    }

    /// Sets a segment register (0 ES, 1 CS, 2 SS, 3 DS, 4 FS, 5 GS) or a table register (6 GDTR, 7 LDTR, 8 IDTR,
    /// 9 TR) with all of its cached parts.
    pub fn set_descriptor(&mut self, index: usize, selector: u16, attributes: u16, limit: u32, base: u64) {
        let at = SEGMENTS + index * 16;
        self.vmcb.write(at, selector);
        self.vmcb.write(at + 2, attributes);
        self.vmcb.write(at + 4, limit);
        self.vmcb.write(at + 8, base);
    }

    pub fn cr0(&self) -> u64 {
        self.vmcb.read(CR0)
    }

    pub fn set_cr0(&mut self, value: u64) {
        self.vmcb.write(CR0, value);
    }

    /// The privilege level the guest runs at (the host keeps its DPMI clients at 0).
    pub fn set_cpl(&mut self, level: u8) {
        self.vmcb.write(0x4CB, level);
    }

    pub fn rip_full(&self) -> u64 {
        self.vmcb.read(RIP)
    }

    pub fn rsp_full(&self) -> u64 {
        self.vmcb.read(RSP)
    }

    pub fn set_rsp_full(&mut self, value: u64) {
        self.vmcb.write(RSP, value);
    }

    pub fn eflags(&self) -> u32 {
        self.vmcb.read::<u64>(RFLAGS) as u32
    }

    pub fn set_eflags(&mut self, value: u32) {
        self.vmcb.write(RFLAGS, value as u64 | 2);
    }

    pub fn eax_full(&self) -> u32 {
        self.vmcb.read::<u64>(RAX) as u32
    }

    pub fn rip(&self) -> u16 {
        self.vmcb.read::<u64>(RIP) as u16
    }

    pub fn rsp(&self) -> u16 {
        self.vmcb.read::<u64>(RSP) as u16
    }

    pub fn set_rsp(&mut self, value: u16) {
        let old: u64 = self.vmcb.read(RSP);
        self.vmcb.write(RSP, old & !0xFFFF | value as u64);
    }

    pub fn rflags(&self) -> u16 {
        self.vmcb.read::<u64>(RFLAGS) as u16
    }

    pub fn set_rflags(&mut self, value: u16) {
        let old: u64 = self.vmcb.read(RFLAGS);
        self.vmcb.write(RFLAGS, old & !0xFFFF | value as u64 | 2);
    }

    pub fn accumulator(&self) -> u16 {
        self.vmcb.read::<u64>(RAX) as u16
    }

    /// Segment register `index` (0 ES, 1 CS, 2 SS, 3 DS, 4 FS, 5 GS) as a real mode segment.
    pub fn segment(&self, index: usize) -> u16 {
        self.vmcb.read::<u16>(SEGMENTS + index * 16)
    }

    pub fn set_segment(&mut self, index: usize, selector: u16) {
        self.vmcb.write(SEGMENTS + index * 16, selector);
        self.vmcb.write(SEGMENTS + index * 16 + 8, (selector as u64) << 4);
    }

    pub fn set_accumulator(&mut self, value: u32, bytes: u8) {
        let old: u64 = self.vmcb.read(RAX);
        let new = match bytes {
            1 => old & !0xFF | (value & 0xFF) as u64,
            2 => old & !0xFFFF | (value & 0xFFFF) as u64,
            _ => value as u64,
        };
        self.vmcb.write(RAX, new);
    }

    /// Runs the guest until it leaves.
    pub fn enter(&mut self, registers: &mut Registers) -> Exit {
        self.run_raw(registers);
        self.exit()
    }

    /// Runs the guest until it leaves; the SVM exit code. #DB and #AC are handed back to the guest and count as an
    /// interrupt of the host.
    pub fn run_raw(&mut self, registers: &mut Registers) -> u64 {
        self.vmcb.write(TLB_CONTROL, 1u8); // flush: the thread may come from another CPU
        let enabled = cpu::interrupts_enabled();
        cpu::cli(); // stay on this CPU
        cpu::wrmsr(EFER, cpu::rdmsr(EFER) | 1 << 12);
        cpu::wrmsr(VM_HSAVE_PA, self.host_save.phys());
        // With GIF clear and IF set, a host interrupt ends the guest and is taken after STGI.
        // interrupts are off until the guest runs (GIF is clear inside), so no thread switch can see the guest's
        // vector registers or lose the host thread's
        vector_swap(self.host_fpu.virt(), self.guest_fpu.virt());
        debug_swap(&mut self.guest_dr);
        unsafe {
            asm!("clgi", "sti", options(nostack));
            svm_enter(self.vmcb.phys(), self.host_extra.phys(), registers);
            asm!("cli", "stgi", options(nostack));
        }
        vector_swap(self.guest_fpu.virt(), self.host_fpu.virt());
        debug_swap(&mut self.guest_dr);
        if enabled {
            cpu::sti();
        }
        match self.vmcb.read::<u64>(EXIT_CODE) {
            0x41 => self.vmcb.write(EVENT_INJECTION, 1u64 << 31 | 3 << 8 | 1),
            0x51 => self.vmcb.write(EVENT_INJECTION, 1u64 << 31 | 3 << 8 | 17 | 1 << 11),
            code => return code,
        }
        0x60
    }

    fn exit(&mut self) -> Exit {
        match self.vmcb.read::<u64>(EXIT_CODE) {
            0x41 | 0x51 => Exit::Interrupted,
            0x60 | 0x61 => Exit::Interrupted,
            0x74 => Exit::Iret,
            0x78 => Exit::Halt,
            // VMMCALL: the caller continues after its 3 bytes
            0x81 => {
                let (cs, ip) = (self.segment(1), self.rip());
                self.set_instruction(ip as u64 + 3);
                Exit::Call { cs, ip }
            }
            0x7B => {
                let info: u64 = self.vmcb.read(EXIT_INFO_1);
                let (port, bytes) = ((info >> 16) as u16, (info >> 4 & 7) as u8);
                if info & 0xC != 0 {
                    return Exit::Other(0x7B); // string and repeated forms are not served yet
                }
                let next: u64 = self.vmcb.read(EXIT_INFO_2);
                self.set_instruction(next);
                if info & 1 != 0 {
                    return Exit::In { port, bytes };
                }
                let value = self.vmcb.read::<u64>(RAX) & (u64::MAX >> (64 - 8 * bytes.clamp(1, 4) as u32));
                Exit::Out { port, value: value as u32, bytes }
            }
            0x400 => {
                // nested page fault: the guest touched memory that is not its RAM
                let (info, address): (u64, u64) = (self.vmcb.read(EXIT_INFO_1), self.vmcb.read(EXIT_INFO_2));
                crate::println!(
                    "[guest memory fault at {address:#x}, error {info:#x}, eip {:#x}, cs {:x?}, cr0 {:#x}, rsp {:#x} ss {:x?}]",
                    self.rip_full(),
                    self.descriptor(1),
                    self.cr0(),
                    self.rsp_full(),
                    self.descriptor(2)
                );
                Exit::Other(0x400)
            }
            code => Exit::Other(code),
        }
    }
}
