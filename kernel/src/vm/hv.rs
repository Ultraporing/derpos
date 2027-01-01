//! What AMD-V (`svm`) and Intel VT-x (`vmx`) have in common: one virtual processor (`Control`), why it left the guest
//! (`Reason`) and the events put into it. The vendor's part is behind `Hardware`; what neither one swaps (vector,
//! XCR0 and debug address registers) is swapped here.

mod long;
pub mod task;
mod world;

use super::memory::Block;
use super::{svm, vmx};
use crate::cpu;
use alloc::boxed::Box;
use core::ops::{Deref, DerefMut};
pub use world::Registers;
use world::{debug_swap, set_xcr0, vector_swap};

/// Why the guest left, in the terms of both vendors. Where an instruction is meant, RIP still stands on it.
pub enum Reason {
    /// An interrupt for the host, or an event that was handed back to the guest: just run again.
    HostInterrupt,
    /// The window that `want_window` asked for is open.
    Window,
    /// The window for a waiting NMI is open (VT-x).
    NmiWindow,
    /// The guest is about to do what `watch_iret` watches for.
    Iret,
    /// The backend did all there was to do.
    Handled,
    Cpuid,
    Msr {
        write: bool,
    },
    Io(Io),
    Halt,
    /// VMMCALL or VMCALL, three bytes.
    Hypercall,
    /// The guest touched guest physical memory that is not there.
    MemoryFault {
        address: u64,
        /// The vendor's own description, for the message.
        error: u64,
        /// An instruction fetch.
        fetch: bool,
        /// An access of the walk through the guest's page tables.
        walk: bool,
    },
    Xsetbv,
    /// A write of CR8 that `watch_task_priority` or `want_window` asked for (AMD-V).
    Cr8Write,
    /// INVD: it would drop what the host has not written back yet.
    CacheDrop,
    /// WBINVD: it would flush the host's caches.
    CacheFlush,
    /// An instruction of the processor that the guest does not have.
    Undefined,
    /// Triple fault.
    Shutdown,
    /// A hardware task switch, which the processor leaves to the host (VT-x); `task::switch` carries it out.
    TaskSwitch(TaskSwitch),
    /// #MC while the guest ran: the host's hardware failed (`run_raw` stops the host).
    MachineCheck,
    /// Anything else, by the vendor's exit code.
    Other(u64),
}

/// What asked for a task switch.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TaskSource {
    Call,
    Iret,
    Jump,
    /// A task gate of the IDT.
    Gate,
}

#[derive(Clone, Copy)]
pub struct TaskSwitch {
    /// Of the new task's TSS.
    pub selector: u16,
    pub source: TaskSource,
    /// The event that came through the task gate: the vendor's information word (VT-x layout) and error code.
    pub event: Option<(u32, u32)>,
    /// Of the instruction that asked.
    pub length: u64,
}

/// An `IN` or `OUT` that left the guest.
#[derive(Clone, Copy)]
pub struct Io {
    pub port: u16,
    pub bytes: u8,
    pub input: bool,
    /// `INS` or `OUTS`.
    pub string: bool,
    /// The instruction behind it.
    pub next: u64,
}

/// What is put into the guest at its next entry.
#[derive(Clone, Copy)]
pub enum Event {
    Interrupt(u8),
    Nmi,
    Exception { vector: u8, error: Option<u32> },
}

/// The control block of one virtual processor, as the vendor keeps it. Descriptor attributes are the twelve bits of
/// AMD-V (type, S, DPL, P, AVL, L, D, G); descriptor indices are ES, CS, SS, DS, FS, GS, GDTR, LDTR, IDTR, TR.
pub trait Hardware: Send {
    /// Runs the guest until it leaves. Interrupts are off, and stay off.
    fn enter(&mut self, registers: &mut Registers) -> Reason;
    /// Back to a processor in real mode with every way out intercepted.
    fn reset(&mut self);
    /// What a guest with an operating system of its own needs, however it starts.
    fn whole_machine(&mut self);

    fn rax(&self) -> u64;
    fn set_rax(&mut self, value: u64);
    fn rip_full(&self) -> u64;
    fn set_instruction(&mut self, rip: u64);
    fn rsp_full(&self) -> u64;
    fn set_rsp_full(&mut self, value: u64);
    fn flags(&self) -> u64;
    fn set_flags(&mut self, value: u64);
    fn descriptor(&self, index: usize) -> (u16, u16, u32, u64);
    fn set_descriptor(&mut self, index: usize, selector: u16, attributes: u16, limit: u32, base: u64);
    /// A real mode segment load: selector and base only.
    fn set_segment(&mut self, index: usize, selector: u16);
    fn cr0(&self) -> u64;
    fn set_cr0(&mut self, value: u64);
    fn cr3(&self) -> u64;
    fn set_cr3(&mut self, value: u64);
    fn cr4(&self) -> u64;
    fn set_cr4(&mut self, value: u64);
    /// The address a page fault is reported at.
    fn set_cr2(&mut self, address: u64);
    /// EFER as the guest sees it.
    fn efer(&self) -> u64;
    fn set_efer(&mut self, value: u64);
    fn pat(&self) -> u64;
    fn set_pat(&mut self, value: u64);
    fn cpl(&self) -> u8;
    fn set_cpl(&mut self, level: u8);
    /// What only a task switch carried out by the host writes (VT-x): EFLAGS with VM, the PAE page directory pointers,
    /// the debug registers a switch changes (`trap`: the new TSS asks for a debug trap).
    fn load_task_state(&mut self, _flags: u64, _pdpte: Option<[u64; 4]>, _trap: bool) {}

    /// STI or a load of SS keeps interrupts out for one instruction.
    fn shadow(&self) -> bool;
    fn end_shadow(&mut self);
    /// Does an event wait for the next entry?
    fn pending(&self) -> bool;
    fn put(&mut self, event: Event);
    /// An event whose delivery the exit cut off is delivered again.
    fn redeliver(&mut self);
    /// Goes behind the instruction that stopped the guest, `length` bytes unless the processor knows better.
    fn advance(&mut self, length: u64);

    /// Is `watch_iret` exact? Else the guest is left as soon as it takes interrupts, which may be inside a handler.
    fn sees_iret(&self) -> bool;
    /// Leave the guest around its next IRET (to deliver the next waiting timer interrupt at once).
    fn watch_iret(&mut self, on: bool);
    /// Leave the guest as soon as it can take an interrupt.
    fn want_window(&mut self);
    fn close_window(&mut self);
    /// Only the task priority holds an interrupt back: the host looks again at the next CR8 write.
    fn watch_task_priority(&mut self);
    /// The guest's CR8.
    fn task_class(&self) -> u8;
    fn set_task_class(&mut self, class: u8);

    /// Is the guest inside an NMI handler, as far as the processor keeps track?
    fn in_nmi(&self) -> bool;
    /// May an NMI be put into the guest now?
    fn takes_nmi(&self) -> bool;
    /// An NMI waits and the guest does not take it: tell when it does.
    fn want_nmi_window(&mut self);
    /// Does the processor itself keep further NMIs out until the handler's IRET?
    fn blocks_nmi(&self) -> bool;
}

/// Can this CPU run guests the way `Machine` needs?
pub fn available() -> Result<(), &'static str> {
    if vendor_is_amd_v() { svm::available() } else { vmx::available() }
}

fn vendor_is_amd_v() -> bool {
    use core::arch::x86_64::__cpuid;
    __cpuid(0x8000_0000).eax >= 0x8000_0001 && __cpuid(0x8000_0001).ecx >> 2 & 1 != 0
}

/// The bits of a nested page table entry that maps a page, beyond the large page bit: present, writable, executable
/// and, for VT-x, the write-back memory type (AMD-V takes it from the guest's PAT and MTRRs).
pub fn leaf_entry() -> u64 {
    if vendor_is_amd_v() { 7 } else { vmx::LEAF }
}

/// The instruction with which guest code calls its host.
pub fn call_instruction() -> [u8; 3] {
    if vendor_is_amd_v() { svm::VMMCALL } else { vmx::VMCALL }
}

/// The vector state of a reset machine; XSTATE_BV (XSAVE header) stays 0, which loads the initial value of the rest.
fn reset_fpu(fpu: &mut Block) {
    fpu.write(0, 0x037Fu16);
    fpu.write(24, 0x1F80u32);
}

/// One virtual processor.
pub struct Control {
    hardware: Box<dyn Hardware>,
    // Neither vendor swaps x87, SSE and AVX registers: the guest would see (and change) those of the host thread that
    // runs it. `run_raw` saves the host's into `host_fpu` and loads the guest's own from `guest_fpu`, and back.
    host_fpu: Block,
    guest_fpu: Block,
    // XCR0 is not swapped either: the guest's (XSETBV), loaded while it runs
    guest_xcr0: u64,
    // nor DR0-DR3: `run_raw` keeps the guest's here
    guest_dr: [u64; 4],
    // nor IA32_XFD and IA32_XFD_ERR (AMX): the guest's writes are kept here
    guest_xfd: (u64, u64),
}

impl Deref for Control {
    type Target = dyn Hardware;

    fn deref(&self) -> &Self::Target {
        &*self.hardware
    }
}

impl DerefMut for Control {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut *self.hardware
    }
}

impl Control {
    /// A processor in real mode on the nested page tables at `nested_root`.
    pub fn new(nested_root: u64) -> Result<Control, &'static str> {
        available()?;
        let hardware: Box<dyn Hardware> = if vendor_is_amd_v() {
            Box::new(svm::Svm::new(nested_root)?)
        } else {
            Box::new(vmx::Vmx::new(nested_root)?)
        };
        let fpu_bytes = cpu::xsave_size().max(512).next_multiple_of(4096);
        let mut guest_fpu = Block::new(fpu_bytes)?;
        reset_fpu(&mut guest_fpu);
        Ok(Control {
            hardware,
            host_fpu: Block::new(fpu_bytes)?,
            guest_fpu,
            guest_xcr0: 1,
            guest_dr: [0; 4],
            guest_xfd: (0, 0),
        })
    }

    /// Back to the state `new` left it in (INIT of a processor), in the same memory.
    pub fn reset(&mut self) {
        self.hardware.reset();
        self.guest_fpu.bytes().fill(0);
        reset_fpu(&mut self.guest_fpu);
        (self.guest_xcr0, self.guest_dr, self.guest_xfd) = (1, [0; 4], (0, 0));
    }

    /// Runs the guest until it leaves.
    pub fn run_raw(&mut self, registers: &mut Registers) -> Reason {
        let enabled = cpu::interrupts_enabled();
        cpu::cli(); // stay on this CPU
        // interrupts are off until the guest is left again, so no thread switch can see the guest's vector registers
        // or lose the host thread's
        // with XFD off while states are loaded: the guest's area may hold tiles
        let cpu_number = crate::task::this_cpu();
        let host_xfd = cpu::features::xfd_now(cpu_number);
        cpu::features::set_xfd(cpu_number, 0);
        vector_swap(self.host_fpu.virt(), self.guest_fpu.virt());
        debug_swap(&mut self.guest_dr);
        set_xcr0(self.guest_xcr0);
        cpu::features::set_xfd(cpu_number, self.guest_xfd.0);
        cpu::features::set_xfd_error(self.guest_xfd.1);
        let reason = self.hardware.enter(registers);
        if matches!(reason, Reason::MachineCheck) {
            panic!("machine check while a guest ran");
        }
        // a first use of tiles in the guest left its mark for the guest's system to read
        if let Some(error) = cpu::features::take_xfd_error() {
            self.guest_xfd.1 = error;
        }
        cpu::features::set_xfd(cpu_number, 0);
        set_xcr0(cpu::xsave_mask());
        vector_swap(self.guest_fpu.virt(), self.host_fpu.virt());
        debug_swap(&mut self.guest_dr);
        cpu::features::set_xfd(cpu_number, host_xfd);
        if enabled {
            cpu::sti();
        }
        reason
    }

    /// IA32_XFD and IA32_XFD_ERR of the guest.
    pub fn xfd(&self) -> (u64, u64) {
        self.guest_xfd
    }

    /// The caller checks that only tile data is named, and that the host has XFD.
    pub fn set_xfd(&mut self, value: Option<u64>, error: Option<u64>) {
        self.guest_xfd = (value.unwrap_or(self.guest_xfd.0), error.unwrap_or(self.guest_xfd.1));
    }

    pub fn xcr0(&self) -> u64 {
        self.guest_xcr0
    }

    /// The caller checks that the host's XCR0 has all of `value`.
    pub fn set_xcr0(&mut self, value: u64) {
        self.guest_xcr0 = value;
    }

    /// The guest's interrupt flag alone (a pending shadow of STI does not count).
    pub fn interrupt_flag(&self) -> bool {
        self.flags() & 1 << 9 != 0
    }

    /// The guest was halted and is let go: no interrupt shadow keeps an interrupt out.
    pub fn wake(&mut self) {
        self.end_shadow();
    }

    /// Can the guest take an interrupt now, and does none wait for its next entry already?
    pub fn ready(&self) -> bool {
        self.interrupt_flag() && !self.shadow() && !self.pending()
    }

    /// Puts the external interrupt `vector` into the guest at its next entry, if it can take one now.
    pub fn inject(&mut self, vector: u8) -> bool {
        if !self.ready() {
            return false;
        }
        self.put(Event::Interrupt(vector));
        true
    }

    /// Like `inject`, but also while the interrupt flag is clear: for the moment right before an IRET.
    pub fn inject_forced(&mut self, vector: u8) -> bool {
        if self.pending() {
            return false;
        }
        self.put(Event::Interrupt(vector));
        true
    }

    pub fn inject_nmi(&mut self) {
        self.put(Event::Nmi);
    }

    /// Raises an exception in the guest at its next entry (RIP stays on the instruction).
    pub fn inject_exception(&mut self, vector: u8, error: Option<u32>) {
        self.put(Event::Exception { vector, error });
    }

    /// Is the guest in protected mode (a DOS extender switched it on)?
    pub fn protected(&self) -> bool {
        self.cr0() & 1 != 0
    }

    /// Goes behind the 2 byte instruction (CPUID, RDMSR, WRMSR) that stopped the guest.
    pub fn skip(&mut self) {
        let next = self.rip_full() + 2;
        self.set_instruction(next);
    }

    pub fn eax(&self) -> u32 {
        self.rax() as u32
    }

    pub fn set_eax(&mut self, value: u32) {
        self.set_rax(value.into());
    }

    pub fn eflags(&self) -> u32 {
        self.flags() as u32
    }

    pub fn set_eflags(&mut self, value: u32) {
        self.set_flags(u64::from(value) | 2);
    }

    pub fn rip(&self) -> u16 {
        self.rip_full() as u16
    }

    pub fn rsp(&self) -> u16 {
        self.rsp_full() as u16
    }

    pub fn set_rsp(&mut self, value: u16) {
        let old = self.rsp_full();
        self.set_rsp_full(old & !0xFFFF | u64::from(value));
    }

    pub fn rflags(&self) -> u16 {
        self.flags() as u16
    }

    pub fn set_rflags(&mut self, value: u16) {
        let old = self.flags();
        self.set_flags(old & !0xFFFF | u64::from(value) | 2);
    }

    pub fn accumulator(&self) -> u16 {
        self.rax() as u16
    }

    /// Segment register `index` (0 ES, 1 CS, 2 SS, 3 DS, 4 FS, 5 GS) as a real mode segment.
    pub fn segment(&self, index: usize) -> u16 {
        self.descriptor(index).0
    }

    pub fn set_accumulator(&mut self, value: u32, bytes: u8) {
        let old = self.rax();
        self.set_rax(match bytes {
            1 => old & !0xFF | u64::from(value & 0xFF),
            2 => old & !0xFFFF | u64::from(value & 0xFFFF),
            _ => value.into(),
        });
    }
}
