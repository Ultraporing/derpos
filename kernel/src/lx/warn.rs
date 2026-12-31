//! `WARN_ON` of a module is an invalid instruction with an entry in `__bug_table`. The exception handler reports it
//! and goes on behind it; `BUG_ON` and every other invalid instruction still stop the system.

use crate::sync::Lock;
use alloc::vec::Vec;

/// `struct bug_entry` with file names: address and file as offsets from their own field, line, flags.
const ENTRY: usize = 12;
const WARNING: u16 = 1;

/// Where the warnings of the loaded modules are, and their source lines.
static WARNINGS: Lock<Vec<(u64, u16)>> = Lock::new(Vec::new());

/// Notes the warnings in a relocated `__bug_table`, which lies at `address`.
pub fn add(table: &[u8], address: u64) {
    for (i, entry) in table.chunks_exact(ENTRY).enumerate() {
        if u16::from_le_bytes([entry[10], entry[11]]) & WARNING == 0 {
            continue;
        }
        let offset = i32::from_le_bytes([entry[0], entry[1], entry[2], entry[3]]);
        let at = (address + (i * ENTRY) as u64).wrapping_add_signed(offset.into());
        WARNINGS.lock().push((at, u16::from_le_bytes([entry[8], entry[9]])));
    }
}

/// Forgets the warnings of the code in `range`: a `BUG_ON` of whatever comes to lie there must not go on.
pub fn remove(range: core::ops::Range<u64>) {
    WARNINGS.lock().retain(|w| !range.contains(&w.0));
}

/// Is the invalid instruction at `rip` a warning of a module? Then it is reported and true returned.
pub fn handle(rip: u64) -> bool {
    let Some(line) = WARNINGS.lock().iter().find(|w| w.0 == rip).map(|w| w.1) else { return false };
    // SAFETY: `rip` is the faulting instruction, so it is mapped; `ud2` is two bytes
    if unsafe { (rip as *const [u8; 2]).read_unaligned() } != [0x0F, 0x0B] {
        return false;
    }
    crate::println!("Linux driver warning (source line {line})");
    true
}
