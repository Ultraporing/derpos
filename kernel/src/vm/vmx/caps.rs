//! What the processor offers for VT-x (the capability MSRs), the controls the guests are run with, and the few VMX
//! instructions.

use crate::cpu;
use core::arch::asm;
use core::arch::x86_64::{__cpuid, __cpuid_count};

const FEATURE_CONTROL: u32 = 0x3A;
const ARCH_CAPABILITIES: u32 = 0x10A;
const FLUSH_CMD: u32 = 0x10B;
const BASIC: u32 = 0x480;
const PROCBASED: u32 = 0x482;
const PROCBASED_2: u32 = 0x48B;
const EPT_VPID: u32 = 0x48C;
const MISC: u32 = 0x485;
const TRUE_PIN: u32 = 0x48D;
const TRUE_PRIMARY: u32 = 0x48E;
const TRUE_EXIT: u32 = 0x48F;
const TRUE_ENTRY: u32 = 0x490;
const CR4_VMXE: u64 = 1 << 13;

// pin-based: external interrupts and NMIs leave the guest, NMI blocking is the guest's own
const PIN: u32 = 1 | 1 << 3 | 1 << 5;
// pin-based, where there is one: the timer that ends a guest's turn by itself
const PREEMPTION_TIMER: u32 = 1 << 6;
pub const INTERRUPT_WINDOW: u32 = 1 << 2;
pub const RDPMC: u32 = 1 << 11;
pub const NMI_WINDOW: u32 = 1 << 22;
// primary: HLT, MWAIT, CR8 loads and stores, I/O and MSR bitmaps, MONITOR, secondary controls
const PRIMARY: u32 = 1 << 7 | 1 << 10 | 1 << 19 | 1 << 20 | 1 << 25 | 1 << 28 | 1 << 29 | 1 << 31;
// secondary: EPT, WBINVD leaves, unrestricted guest. RDTSCP, INVPCID, XSAVES and the like stay off: #UD
const SECONDARY: u32 = 1 << 1 | 1 << 6 | 1 << 7;
// exit: save DR7 and DEBUGCTL, 64-bit host, save and load PAT and EFER
const EXIT: u32 = 1 << 2 | 1 << 9 | 1 << 18 | 1 << 19 | 1 << 20 | 1 << 21;
// entry: load DR7 and DEBUGCTL, PAT, EFER
const ENTRY: u32 = 1 << 2 | 1 << 14 | 1 << 15;
pub const ENTRY_LONG_MODE: u32 = 1 << 9;

#[derive(Clone, Copy)]
pub struct Controls {
    pub pin: u32,
    pub primary: u32,
    pub secondary: u32,
    pub exit: u32,
    pub entry: u32,
    pub revision: u32,
    /// The CPU is open to L1TF and can flush its first level data cache: done before every entry.
    pub flush_l1d: bool,
    /// The INVEPT type to use: all contexts, else one.
    pub invept: u64,
    /// The shift from TSC ticks to those of the preemption timer, where the CPU has one.
    pub preemption: Option<u32>,
}

/// `wanted` adjusted to what the capability MSR `msr` demands (low half) and allows (high half); `None` if something
/// wanted (or `later`, which is switched on while running) is not allowed.
fn adjust(msr: u32, wanted: u32, later: u32) -> Option<u32> {
    let value = cpu::rdmsr(msr);
    let (required, allowed) = (value as u32, (value >> 32) as u32);
    ((wanted | later) & !allowed == 0).then_some((wanted | required) & allowed)
}

/// TPAUSE, UMONITOR and UMWAIT of a guest (#UD without this secondary control), where the CPU has both.
fn user_wait_control() -> u32 {
    let has = __cpuid(0).eax >= 7 && __cpuid_count(7, 0).ecx >> 5 & 1 != 0;
    if has { (cpu::rdmsr(PROCBASED_2) >> 32) as u32 & 1 << 26 } else { 0 }
}

/// Whether guests of this machine may use WAITPKG.
pub fn user_wait() -> bool {
    // the capability MSR is there with VT-x and secondary controls
    __cpuid(1).ecx >> 5 & 1 != 0 && cpu::rdmsr(PROCBASED) >> 63 != 0 && user_wait_control() != 0
}

/// L1TF: a guest can read what lies in the first level cache through page table entries that are not present. Affected
/// are CPUs that do not say RDCL_NO; the flush command comes with their microcode (CPUID.7.EDX bit 28).
fn needs_l1d_flush() -> bool {
    if __cpuid(0).eax < 7 {
        return false;
    }
    let edx = __cpuid_count(7, 0).edx;
    let immune = edx >> 29 & 1 != 0 && cpu::rdmsr(ARCH_CAPABILITIES) & 1 != 0;
    edx >> 28 & 1 != 0 && !immune
}

pub fn flush_l1d() {
    cpu::wrmsr(FLUSH_CMD, 1);
}

fn read_controls() -> Option<Controls> {
    let basic = cpu::rdmsr(BASIC);
    // TRUE control MSRs, a VMCS of at most a page in write-back memory
    if basic >> 55 & 1 == 0 || basic >> 32 & 0x1FFF > 4096 || basic >> 50 & 0xF != 6 {
        return None;
    }
    if cpu::rdmsr(PROCBASED) >> 63 == 0 {
        return None;
    }
    let secondary = adjust(PROCBASED_2, SECONDARY, 0)? | user_wait_control();
    // 4-level walk, write-back tables, 2 MiB pages, INVEPT and one of its two useful types
    let ept = cpu::rdmsr(EPT_VPID);
    let needed = 1 << 6 | 1 << 14 | 1 << 16 | 1 << 20;
    if ept & needed != needed || ept & (1 << 25 | 1 << 26) == 0 {
        return None;
    }
    let timer = (cpu::rdmsr(TRUE_PIN) >> 32) as u32 & PREEMPTION_TIMER;
    Some(Controls {
        pin: adjust(TRUE_PIN, PIN | timer, 0)?,
        primary: adjust(TRUE_PRIMARY, PRIMARY, INTERRUPT_WINDOW | NMI_WINDOW | RDPMC)?,
        secondary,
        exit: adjust(TRUE_EXIT, EXIT, 0)?,
        entry: adjust(TRUE_ENTRY, ENTRY, ENTRY_LONG_MODE)?,
        revision: basic as u32 & 0x7FFF_FFFF,
        flush_l1d: needs_l1d_flush(),
        invept: if ept >> 26 & 1 != 0 { 2 } else { 1 },
        preemption: (timer != 0).then(|| cpu::rdmsr(MISC) as u32 & 0x1F),
    })
}

/// The controls of this CPU, or why it cannot run the guests.
pub fn controls() -> Result<Controls, &'static str> {
    if __cpuid(1).ecx >> 5 & 1 == 0 {
        return Err("this CPU has neither AMD-V nor Intel VT-x");
    }
    let feature = cpu::rdmsr(FEATURE_CONTROL);
    if feature & 1 != 0 && feature >> 2 & 1 == 0 {
        return Err("Intel VT-x is switched off in the firmware settings");
    }
    read_controls().ok_or("this CPU has VT-x without EPT, unrestricted guest or other things the guests need")
}

fn read_cr4() -> u64 {
    let value: u64;
    // SAFETY: reading a control register in ring 0
    unsafe { asm!("mov {}, cr4", out(reg) value, options(nostack, preserves_flags)) }
    value
}

fn write_cr4(value: u64) {
    // SAFETY: only CR4.VMXE differs from what the CPU had
    unsafe { asm!("mov cr4, {}", in(reg) value, options(nostack, preserves_flags)) }
}

/// Runs `body` in VMX root operation of this CPU and leaves it again: nothing of VT-x stays on a CPU the thread may
/// leave, and INIT, sleep and reset work as ever. Interrupts are off. `None`: the CPU refused VMXON.
pub fn in_root<T>(region: u64, body: impl FnOnce() -> T) -> Option<T> {
    let feature = cpu::rdmsr(FEATURE_CONTROL);
    if feature & 1 == 0 {
        cpu::wrmsr(FEATURE_CONTROL, feature | 1 << 2 | 1); // VMXON outside SMX, locked
    }
    let cr4 = read_cr4();
    write_cr4(cr4 | CR4_VMXE);
    let failed: u8;
    // SAFETY: CR4.VMXE is on, the region is a page of ours with the revision in it
    unsafe { asm!("vmxon qword ptr [{}]", "setna {}", in(reg) &region, out(reg_byte) failed, options(nostack)) }
    let result = (failed == 0).then(|| {
        let result = body();
        // SAFETY: VMXON succeeded
        unsafe { asm!("vmxoff", options(nostack)) }
        result
    });
    write_cr4(cr4);
    result
}

/// Makes `region` the current VMCS, cleared, so that VMLAUNCH is due. In VMX root operation.
pub fn load_vmcs(region: u64) -> bool {
    let failed: u8;
    // SAFETY: a page of ours with the revision in it
    unsafe {
        asm!("vmclear qword ptr [{0}]", "setna {1}", "jna 2f", "vmptrld qword ptr [{0}]", "setna {1}", "2:",
            in(reg) &region, out(reg_byte) failed, options(nostack));
    }
    failed == 0
}

/// Writes the current VMCS back to memory: it may be loaded on another CPU next.
pub fn clear_vmcs(region: u64) {
    // SAFETY: as in `load_vmcs`
    unsafe { asm!("vmclear qword ptr [{}]", in(reg) &region, options(nostack)) }
}

/// In VMX root operation with a current VMCS. A field the CPU does not have only sets flags, and then the entry
/// fails or the value is missed, which `adjust` rules out for the optional ones.
pub fn write(field: u64, value: u64) {
    // SAFETY: see above
    unsafe { asm!("vmwrite {}, {}", in(reg) field, in(reg) value, options(nostack)) }
}

pub fn read(field: u64) -> u64 {
    let value: u64;
    // SAFETY: as for `write`
    unsafe { asm!("vmread {}, {}", out(reg) value, in(reg) field, options(nostack)) }
    value
}

/// Drops what the CPU remembers of the tables of `eptp` (all of them for type 2): pages are remapped, and another
/// guest may have had the same table page before.
pub fn invept(kind: u64, eptp: u64) {
    let descriptor = [eptp, 0];
    // SAFETY: in VMX root operation, with a type the CPU offers
    unsafe { asm!("invept {}, [{}]", in(reg) kind, in(reg) &descriptor, options(nostack)) }
}
