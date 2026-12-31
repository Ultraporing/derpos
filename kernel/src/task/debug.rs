//! The debug registers of a thread (hardware breakpoints and watchpoints). A program sets them with
//! `SetThreadContext`; the kernel holds them in the CPU while the thread runs and only there. Only what a program may
//! have gets into them: addresses of its own half, no I/O breakpoints, no general detect.

use super::rq::with_local;
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Default)]
pub struct DebugRegs {
    address: [AtomicU64; 4],
    /// DR7 as it goes into the CPU, 0 while nothing is enabled.
    control: AtomicU64,
    /// DR6 of the thread's last debug exception.
    status: AtomicU64,
}

/// The values of DR0 to DR3, DR6 and DR7.
#[derive(Clone, Copy, Default)]
pub struct Watches {
    pub address: [u64; 4],
    pub status: u64,
    pub control: u64,
}

const USER_HALF: u64 = 1 << 47;

impl Watches {
    /// What of this a program may have: a slot with an address outside its half or an I/O breakpoint is off.
    fn allowed(mut self) -> Watches {
        // the enable and exact bits, then type and length of each slot
        self.control &= 0xFFFF_03FF;
        for slot in 0..4 {
            let kind = self.control >> (16 + 4 * slot) & 3;
            if self.address[slot] >= USER_HALF || kind == 2 {
                self.address[slot] = 0;
                self.control &= !(3 << (2 * slot) | 0xF << (16 + 4 * slot));
            }
        }
        if self.control & 0xFF == 0 {
            self.control = 0;
        }
        self
    }
}

impl DebugRegs {
    pub(super) fn get(&self) -> Watches {
        Watches {
            address: core::array::from_fn(|i| self.address[i].load(Ordering::Relaxed)),
            status: self.status.load(Ordering::Relaxed),
            control: self.control.load(Ordering::Relaxed),
        }
    }

    pub(super) fn set(&self, watches: Watches) {
        let watches = watches.allowed();
        for (slot, value) in self.address.iter().zip(watches.address) {
            slot.store(value, Ordering::Relaxed);
        }
        self.control.store(watches.control, Ordering::Relaxed);
    }
}

/// Which CPUs have breakpoints enabled (more than 64 CPUs share a bit and write DR7 once more).
static ARMED: [AtomicBool; super::MAX_CPUS] = [const { AtomicBool::new(false) }; super::MAX_CPUS];

/// Puts a thread's debug registers into this CPU (None: a kernel thread). Interrupts are off.
pub(super) fn load(cpu: usize, regs: Option<&DebugRegs>) {
    let control = regs.map_or(0, |r| r.control.load(Ordering::Relaxed));
    if control == 0 {
        if ARMED[cpu].swap(false, Ordering::Relaxed) {
            // SAFETY: nothing enabled
            unsafe { asm!("mov dr7, {}", in(reg) 0x400u64) }
        }
        return;
    }
    let address = regs.map_or([0; 4], |r| r.get().address);
    // SAFETY: `Watches::allowed` checked them: addresses of the lower half, which the kernel's #DB stub may hit
    unsafe {
        asm!("mov dr0, {}", "mov dr1, {}", "mov dr2, {}", "mov dr3, {}", "mov dr7, {}",
            in(reg) address[0], in(reg) address[1], in(reg) address[2], in(reg) address[3], in(reg) control | 0x400);
    }
    ARMED[cpu].store(true, Ordering::Relaxed);
}

/// The debug registers of the running thread (`object` None) or of the thread of this process with that thread object;
/// None if there is no such thread.
pub fn watches(object: Option<u64>) -> Option<Watches> {
    super::control::control(object).map(|c| c.debug.get())
}
pub fn control_watches(control: &super::Control) -> Watches {
    control.debug.get()
}

/// Sets DR0 to DR3 and DR7 of a thread that holds still (`Control::with_state`), or of one that has ended.
pub fn set_control_watches(control: &super::Control, watches: Watches) {
    control.debug.set(watches);
    reload_watches();
}

/// What a debugger writes into DR6 of a thread that holds still.
pub fn set_control_status(control: &super::Control, status: u64) {
    control.debug.status.store(status, Ordering::Relaxed);
}

/// The running thread takes its debug registers again: another thread may have set them.
pub(super) fn reload_watches() {
    with_local(|rq, cpu| {
        // SAFETY: the running thread of this CPU, whose queue is locked
        let own = unsafe { (*rq.current).user.as_deref() };
        load(cpu, own.map(|u| &u.control.debug));
    });
}

/// A debug exception of the running thread: DR6 is kept for its exception record and cleared in the CPU.
pub fn take_status() {
    let status: u64;
    // SAFETY: reads DR6 and writes its value after reset
    unsafe { asm!("mov {}, dr6", "mov dr6, {}", out(reg) status, in(reg) 0xFFFF_0FF0u64) }
    if let Some(control) = super::control::control(None) {
        control.debug.status.store(status, Ordering::Relaxed);
    }
}

/// For `selftest`: an execution breakpoint on kernel code is passed (without RF this would not come back).
pub fn selftest() -> bool {
    #[inline(never)]
    extern "C" fn probe() -> u32 {
        core::hint::black_box(7)
    }
    let were = crate::cpu::interrupts_enabled();
    crate::cpu::cli();
    // SAFETY: a kernel thread has no breakpoints of its own, and no task switch comes while this one is enabled
    unsafe { asm!("mov dr0, {}", "mov dr7, {}", in(reg) probe as *const () as u64, in(reg) 0x401u64) }
    let through = core::hint::black_box(probe as extern "C" fn() -> u32)() == 7;
    // SAFETY: nothing enabled again
    unsafe { asm!("mov dr7, {}", in(reg) 0x400u64) }
    if were {
        crate::cpu::sti();
    }
    through
}
