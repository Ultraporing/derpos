//! The vector registers of a thread as an XSAVE area (or the 512 bytes of FXSAVE): kept across thread switches, and
//! copied to and from the frames of signal handlers.

use crate::cpu;
use alloc::alloc::{alloc_zeroed, dealloc};
use core::alloc::Layout;

/// Where MXCSR lies, and the mask of the bits it may have, in the image.
const MXCSR: usize = 24;
const MXCSR_MASK: usize = 28;
/// The XSAVE header: the states present (8 bytes), then bytes that have to be zero.
const HEADER: usize = 512;

pub struct VectorState {
    area: *mut u8,
    layout: Layout,
}

unsafe impl Send for VectorState {}

impl VectorState {
    pub fn new() -> VectorState {
        let layout = Layout::from_size_align(cpu::xsave_size().max(512), 64).unwrap();
        let area = unsafe { alloc_zeroed(layout) };
        assert!(!area.is_null(), "out of memory");
        unsafe {
            // x87 control word and MXCSR with all exceptions masked; XSTATE_BV stays 0
            (area as *mut u16).write(0x037F);
            (area.add(MXCSR) as *mut u32).write(0x1F80);
        }
        VectorState { area, layout }
    }

    pub fn save(&mut self) {
        let mask = cpu::xsave_mask();
        unsafe {
            if mask != 0 {
                core::arch::asm!("xsave64 [{}]", in(reg) self.area, in("eax") mask as u32, in("edx") (mask >> 32) as u32);
            } else {
                core::arch::asm!("fxsave64 [{}]", in(reg) self.area);
            }
        }
    }

    pub fn restore(&self) {
        let mask = cpu::xsave_mask();
        unsafe {
            if mask != 0 {
                core::arch::asm!("xrstor64 [{}]", in(reg) self.area, in("eax") mask as u32, in("edx") (mask >> 32) as u32);
            } else {
                core::arch::asm!("fxrstor64 [{}]", in(reg) self.area);
            }
        }
    }

    /// The image, as it lies in a signal frame.
    pub fn bytes(&self) -> &[u8] {
        // SAFETY: the area is ours and that long
        unsafe { core::slice::from_raw_parts(self.area, self.layout.size()) }
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: as above
        unsafe { core::slice::from_raw_parts_mut(self.area, self.layout.size()) }
    }

    /// Makes an image that a program may have changed one that the restore instruction accepts: reserved bits of
    /// MXCSR and unknown or compacted states would fault in the kernel.
    pub fn sanitize(&mut self) {
        let mut current = VectorState::new();
        current.save();
        let allowed = match u32::from_le_bytes(current.bytes()[MXCSR_MASK..MXCSR_MASK + 4].try_into().unwrap()) {
            0 => 0xFFBF,
            mask => mask,
        };
        let bytes = self.bytes_mut();
        let mxcsr = u32::from_le_bytes(bytes[MXCSR..MXCSR + 4].try_into().unwrap()) & allowed;
        bytes[MXCSR..MXCSR + 4].copy_from_slice(&mxcsr.to_le_bytes());
        if cpu::xsave_mask() != 0 && bytes.len() >= HEADER + 64 {
            let present = u64::from_le_bytes(bytes[HEADER..HEADER + 8].try_into().unwrap()) & cpu::xsave_mask();
            bytes[HEADER..HEADER + 8].copy_from_slice(&present.to_le_bytes());
            bytes[HEADER + 8..HEADER + 64].fill(0);
        }
    }
}

/// The x87 and SSE control as at the start of a program, for a signal handler: the flags of the fault it handles
/// must not raise it again.
pub fn reset_control() {
    let mxcsr: u32 = 0x1F80;
    // SAFETY: only the thread's own floating point control changes
    unsafe { core::arch::asm!("fninit", "ldmxcsr [{}]", in(reg) &mxcsr) }
}

impl Drop for VectorState {
    fn drop(&mut self) {
        unsafe { dealloc(self.area, self.layout) }
    }
}
