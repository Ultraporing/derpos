//! Thread local storage of 32 bit programs: one segment of the program's own in every CPU's GDT, and the FS and GS
//! selectors, which belong to the thread. The kernel does not use FS or GS itself, so they still hold the program's
//! values when a thread leaves the CPU.

use core::arch::asm;

/// The GDT slot of the running thread's segment, as `set_thread_area` names it.
pub const TLS_ENTRY: u32 = 8;
const TLS_INDEX: u16 = TLS_ENTRY as u16 * 8;
/// The user data segment (0x2B), without its privilege bits.
const DATA_INDEX: u16 = 0x28;

/// What a program passes to `set_thread_area` (Linux `struct user_desc`). All of it is untrusted.
pub struct UserDesc {
    pub entry: u32,
    pub base: u32,
    pub limit: u32,
    pub flags: u32,
}

impl UserDesc {
    /// The descriptor to put into the slot (0: empty it). The kernel builds it: always a data segment of ring 3 for
    /// 32 bit code; code, system and 64 bit segments cannot be asked for.
    pub fn descriptor(&self) -> Option<u64> {
        // flags: seg_32bit, contents (2), read_exec_only, limit_in_pages, seg_not_present, useable, lm
        const EMPTY: u32 = 0x28; // read only and not present, as Linux clears a slot
        if self.entry != u32::MAX && self.entry != TLS_ENTRY {
            return None;
        }
        if self.base == 0 && self.limit == 0 && self.flags & 0xFF == EMPTY {
            return Some(0);
        }
        // 32 bit; no code or expand-down, present, not long mode
        if self.flags & 0xA7 != 1 || self.limit > 0xF_FFFF {
            return None;
        }
        let (base, limit) = (self.base as u64, self.limit as u64);
        // present, ring 3, data, accessed (so the CPU never writes the table), writable unless read only
        let access: u64 = if self.flags & 8 == 0 { 0xF3 } else { 0xF1 };
        let size = 4 | (self.flags >> 4 & 1) << 3 | self.flags >> 6 & 1; // D, G (limit in pages), AVL
        Some(
            limit & 0xFFFF
                | (base & 0xFF_FFFF) << 16
                | access << 40
                | (limit >> 16) << 48
                | (size as u64) << 52
                | (base >> 24) << 56,
        )
    }
}

/// The FS and GS selectors as they are now.
pub fn segments() -> [u16; 2] {
    let (fs, gs): (u16, u16);
    unsafe { asm!("mov {0:x}, fs", "mov {1:x}, gs", out(reg) fs, out(reg) gs) }
    [fs, gs]
}

/// Loads FS and GS for a 32 bit thread whose slot holds `tls`. A selector that the program could have loaded but that
/// is not one of these two would fault here, in the kernel: it becomes null.
pub(super) fn load(tls: u64, selectors: [u16; 2]) {
    let [fs, gs] = selectors.map(|s| match s & !3 {
        DATA_INDEX => s,
        TLS_INDEX if tls != 0 => s,
        _ => 0,
    });
    // SAFETY: null, the user data segment, or the present data segment in the slot
    unsafe { asm!("mov fs, {0:x}", "mov gs, {1:x}", in(reg) fs, in(reg) gs) }
}

/// DS, ES, FS and GS of the running 64 bit thread.
pub fn data_selectors() -> [u16; 4] {
    let (ds, es, fs, gs): (u16, u16, u16, u16);
    // SAFETY: reads four registers
    unsafe {
        asm!("mov {0:x}, ds", "mov {1:x}, es", "mov {2:x}, fs", "mov {3:x}, gs", out(reg) ds, out(reg) es,
        out(reg) fs, out(reg) gs, options(nostack))
    }
    [ds, es, fs, gs]
}

/// Gives a 64 bit thread its data selectors back. What it cannot have loaded itself (a slot that changed since) would
/// fault here, in the kernel: it becomes null. Loading FS or GS clears the base, which the caller sets afterwards.
pub fn load_data_selectors(selectors: [u16; 4]) {
    let now = data_selectors();
    let [ds, es, fs, gs] = selectors.map(|s| if matches!(s, 0..=3 | 0x2B | 0x33) { s } else { 0 });
    macro_rules! load {
        ($register:literal, $value:expr, $old:expr) => {
            if $value != $old {
                // SAFETY: null, the user data segment or the readable user code segment
                unsafe { asm!(concat!("mov ", $register, ", {0:x}"), in(reg) $value, options(nostack)) }
            }
        };
    }
    load!("ds", ds, now[0]);
    load!("es", es, now[1]);
    load!("fs", fs, now[2]);
    load!("gs", gs, now[3]);
}
