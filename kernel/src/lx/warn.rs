//! `WARN_ON` of a module is an invalid instruction with an entry in `__bug_table`. The exception handler reports it
//! and goes on behind it; `BUG_ON` and every other invalid instruction still stop the system.

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// `struct bug_entry` with file names: address and file as offsets from their own field, line, flags.
const ENTRY: usize = 12;
const WARNING: u16 = 1;

/// Where the warnings of the loaded modules are, and their source lines.
static AT: [AtomicU64; 1024] = [const { AtomicU64::new(0) }; 1024];
static LINES: [AtomicU64; 1024] = [const { AtomicU64::new(0) }; 1024];
static COUNT: AtomicUsize = AtomicUsize::new(0);

/// Notes the warnings in a relocated `__bug_table`, which lies at `address`.
pub fn add(table: &[u8], address: u64) {
    for (i, entry) in table.chunks_exact(ENTRY).enumerate() {
        if u16::from_le_bytes([entry[10], entry[11]]) & WARNING == 0 {
            continue;
        }
        let offset = i32::from_le_bytes([entry[0], entry[1], entry[2], entry[3]]);
        let at = (address + (i * ENTRY) as u64).wrapping_add_signed(offset.into());
        let n = COUNT.fetch_add(1, Ordering::SeqCst);
        if n >= AT.len() {
            return; // a warning past the table stops the system
        }
        LINES[n].store(u16::from_le_bytes([entry[8], entry[9]]).into(), Ordering::SeqCst);
        AT[n].store(at, Ordering::SeqCst);
    }
}

/// Is the invalid instruction at `rip` a warning of a module? Then it is reported and true returned.
pub fn handle(rip: u64) -> bool {
    let count = COUNT.load(Ordering::SeqCst).min(AT.len());
    let Some(n) = AT[..count].iter().position(|a| a.load(Ordering::SeqCst) == rip) else { return false };
    // SAFETY: `rip` is the faulting instruction, so it is mapped; `ud2` is two bytes
    if unsafe { (rip as *const [u8; 2]).read_unaligned() } != [0x0F, 0x0B] {
        return false;
    }
    crate::println!("Linux driver warning (source line {})", LINES[n].load(Ordering::SeqCst));
    true
}
