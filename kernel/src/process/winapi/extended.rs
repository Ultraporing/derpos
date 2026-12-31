//! What a Windows CONTEXT holds beyond the general registers: the extended state (XSTATE: AVX, AVX-512, tiles) behind
//! a CONTEXT_EX in the frame of an exception, and the debug registers. For 64 bit and 32 bit programs.

use super::*;
use crate::task::{self, VectorState};

/// CONTEXT_XSTATE without its architecture bit.
const XSTATE: u8 = 0x40;
/// The XSAVE image starts with the 512 bytes of FXSAVE, which a CONTEXT holds elsewhere.
const LEGACY: usize = 512;

/// The extended state of the faulting thread, for the frame of its exception; nothing without XSAVE or memory.
pub(in crate::process) struct Extended {
    state: Option<VectorState>,
    size: usize,
}

impl Extended {
    pub fn of_thread() -> Extended {
        let state = Some(()).filter(|_| crate::cpu::xsave_mask() & !3 != 0).and_then(|_| task::vector_state());
        let mut extended = Extended { state, size: 0 };
        if let Some(state) = &mut extended.state {
            state.save();
            // without the trailing magic of a signal frame
            extended.size = state.signal_image(task::permitted_state(), 0).len() - 4;
        }
        extended
    }

    /// The bytes of the XSTATE area (header and components).
    pub fn length(&self) -> u64 {
        self.size.saturating_sub(LEGACY) as u64
    }

    /// Writes the CONTEXT_EX behind the CONTEXT of `size` bytes at `context` in `frame` and flags the CONTEXT; the
    /// XSTATE area starts `distance` bytes behind the CONTEXT's end.
    pub fn fill(&self, frame: &mut [u8], context: usize, size: usize, distance: u64) {
        if self.length() == 0 {
            return;
        }
        // All, Legacy, XState: offset from the CONTEXT_EX and length
        let back = (size as u32).wrapping_neg();
        let all = size as u32 + distance as u32 + self.length() as u32;
        let chunks = [back, all, back, size as u32, distance as u32, self.length() as u32];
        for (i, value) in chunks.into_iter().enumerate() {
            frame[context + size + 4 * i..][..4].copy_from_slice(&value.to_le_bytes());
        }
        let flags = if size == CONTEXT64 { 0x30 } else { 0 };
        frame[context + flags] |= XSTATE;
    }

    /// The area goes to `at`, which the caller checked to be the program's.
    pub fn write(mut self, at: u64) {
        let (size, length) = (self.size, self.length() as usize);
        if length != 0
            && let Some(state) = &mut self.state
        {
            let image = state.signal_image(task::permitted_state(), 0);
            usercopy::write_slice(at, &image[LEGACY..size]);
        }
    }
}

const CONTEXT64: usize = 0x4D0;

/// Dr0 to Dr3, Dr6 and Dr7 of the running thread, `width` bytes each, at `at` of a frame that holds zeros.
pub(in crate::process) fn debug_registers(frame: &mut [u8], at: usize, width: usize) {
    let watches = task::watches(None).unwrap_or_default();
    let values = watches.address.into_iter().chain([watches.status, watches.control]);
    for (i, value) in values.enumerate() {
        frame[at + i * width..][..width].copy_from_slice(&value.to_le_bytes()[..width]);
    }
}
