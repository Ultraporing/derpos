//! The pointer of VMware's "backdoor", which QEMU has too: the host's pointer position without a grab, or movement
//! while a program holds the pointer, switched at run time. Only looked for under a hypervisor.
//! The PS/2 mouse only announces that something is there; its bytes are ignored once this is in use.

use super::{Event, MouseEvent, submit};
use core::sync::atomic::{AtomicBool, Ordering};

const MAGIC: u32 = 0x564D_5868; // "VMXh"
const PORT: u32 = 0x5658;
const GET_VERSION: u32 = 10;
const DATA: u32 = 39;
const STATUS: u32 = 40;
const COMMAND: u32 = 41;
const READ_ID: u32 = 0x4541_4552;
const ID: u32 = 0x3442_554A;
const ABSOLUTE: u32 = 0x5342_4152;
const RELATIVE: u32 = 0x4C45_5252;

static PRESENT: AtomicBool = AtomicBool::new(false);
static IS_RELATIVE: AtomicBool = AtomicBool::new(false);

/// One call: `command` with its argument; the four registers that come back.
fn call(command: u32, argument: u32) -> [u32; 4] {
    let (a, b, c, d): (u32, u32, u32, u32);
    // SAFETY: reading the port changes no memory; without a hypervisor that knows it, nothing answers
    unsafe {
        core::arch::asm!(
            "xchg {b:r}, rbx",
            "in eax, dx",
            "xchg {b:r}, rbx",
            b = inout(reg) argument => b,
            inout("eax") MAGIC => a,
            inout("ecx") command => c,
            inout("edx") PORT => d,
            options(nomem, nostack, preserves_flags),
        );
    }
    [a, b, c, d]
}

pub fn init() {
    let hypervisor = core::arch::x86_64::__cpuid(1).ecx & 1 << 31 != 0;
    if !hypervisor || call(GET_VERSION, !MAGIC)[1] != MAGIC {
        return;
    }
    call(COMMAND, READ_ID);
    if call(STATUS, 0)[0] & 0xFFFF == 0 || call(DATA, 1)[0] != ID {
        return;
    }
    call(COMMAND, ABSOLUTE);
    PRESENT.store(true, Ordering::Release);
}

pub fn present() -> bool {
    PRESENT.load(Ordering::Acquire)
}

/// Movement instead of positions, for a program that holds the pointer. QEMU then asks for a click to grab it.
pub fn set_relative(relative: bool) {
    if present() && IS_RELATIVE.swap(relative, Ordering::AcqRel) != relative {
        call(COMMAND, if relative { RELATIVE } else { ABSOLUTE });
    }
}

pub fn poll() {
    if !present() {
        return;
    }
    for _ in 0..64 {
        let status = call(STATUS, 0)[0];
        // an error (all high bits) or no whole packet of four words
        if status >> 16 == 0xFFFF || status & 0xFFFF < 4 {
            return;
        }
        let [flags, x, y, z] = call(DATA, 4);
        let buttons = [(0x20, MouseEvent::LEFT), (0x10, MouseEvent::RIGHT), (0x08, MouseEvent::MIDDLE)]
            .iter()
            .filter(|(bit, _)| flags & bit != 0)
            .fold(0, |all, (_, button)| all | button);
        let relative = flags & 0x0001_0000 != 0 || IS_RELATIVE.load(Ordering::Acquire);
        let (dx, dy, absolute) = if relative {
            (x as i32, y as i32, None)
        } else {
            (0, 0, Some((x.min(0xFFFF) as u16, y.min(0xFFFF) as u16)))
        };
        // the wheel counts towards the user here
        submit(Event::Mouse(MouseEvent { dx, dy, buttons, absolute, wheel: -(z as i32).clamp(-8, 8) }));
    }
}
