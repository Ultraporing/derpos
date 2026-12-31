//! The vector, tile and protection key registers of a thread as an XSAVE area (or the 512 bytes of FXSAVE): kept
//! across thread switches, and copied to and from the frames of signal handlers. The area's size comes from CPUID. A
//! thread that has not used a component that XFD guards (AMX tile data) has a small area without it.

use crate::cpu::{self, features};
use alloc::alloc::{alloc_zeroed, dealloc};
use core::alloc::Layout;
use core::sync::atomic::{AtomicU32, Ordering};

/// Where MXCSR lies in the image.
const MXCSR: usize = 24;
/// The XSAVE header: the states present (8 bytes), then bytes that have to be zero.
const HEADER: usize = 512;
/// The bytes Linux leaves to software in a signal frame: magic, extended size, features, size of the area.
const SOFTWARE: usize = 464;
const MAGIC1: u32 = 0x4650_5853;
const MAGIC2: u32 = 0x4650_5845;
/// MXCSR's bits that may be set (MXCSR_MASK of this processor, read at the first save).
static MXCSR_ALLOWED: AtomicU32 = AtomicU32::new(0);

pub struct VectorState {
    area: *mut u8,
    layout: Layout,
    /// Has room for every component of XCR0.
    full: bool,
}

unsafe impl Send for VectorState {}

impl VectorState {
    /// The state a thread starts with; None without memory.
    pub fn with_room(full: bool) -> Option<VectorState> {
        VectorState::sized(full, 0)
    }

    /// A state whose area also has room for the components of `room`, for the image of a signal frame.
    pub fn sized(full: bool, room: u64) -> Option<VectorState> {
        let full = full || features::dynamic_mask() == 0;
        let mask = cpu::xsave_mask() & if full { !0 } else { !features::dynamic_mask() | room };
        let size = if mask == 0 { 512 } else { features::size_of_mask(mask) };
        // room for the trailing magic of a signal frame
        let layout = Layout::from_size_align(size + 8, 64).ok()?;
        // SAFETY: the layout is not empty
        let area = unsafe { alloc_zeroed(layout) };
        if area.is_null() {
            return None;
        }
        let mut state = VectorState { area, layout, full };
        let bytes = state.bytes_mut();
        // x87 control word and MXCSR with all exceptions masked
        bytes[..2].copy_from_slice(&0x037Fu16.to_le_bytes());
        bytes[MXCSR..MXCSR + 4].copy_from_slice(&0x1F80u32.to_le_bytes());
        // PKRU as Linux starts a program
        if features::protection_keys() {
            let at = features::component(9).0;
            bytes[at..at + 4].copy_from_slice(&features::INITIAL_PKRU.to_le_bytes());
            bytes[HEADER..HEADER + 8].copy_from_slice(&features::PKRU.to_le_bytes());
        }
        Some(state)
    }

    /// The state a new thread starts with.
    pub fn new() -> VectorState {
        VectorState::with_room(false).expect("out of memory")
    }

    pub fn is_full(&self) -> bool {
        self.full
    }

    /// What IA32_XFD has to hold while this thread runs.
    pub fn xfd(&self) -> u64 {
        if self.full { 0 } else { features::dynamic_mask() }
    }

    pub fn save(&mut self) {
        let mask = cpu::xsave_mask() & !self.xfd();
        // SAFETY: a 64 byte aligned area with room for the components of `mask`
        unsafe {
            if mask != 0 {
                core::arch::asm!("xsave64 [{}]", in(reg) self.area, in("eax") mask as u32, in("edx") (mask >> 32) as u32);
            } else {
                core::arch::asm!("fxsave64 [{}]", in(reg) self.area);
            }
        }
    }

    /// Loads every component; those the header does not name become initial (a small area never names tile data, so
    /// nothing of another thread stays in the registers).
    pub fn restore(&self) {
        let mask = cpu::xsave_mask();
        // SAFETY: an area that XSAVE wrote or `sanitize` checked; a component that is not in its header is not read
        unsafe {
            forget_x87_pointers(self.area);
            if mask != 0 {
                core::arch::asm!("xrstor64 [{}]", in(reg) self.area, in("eax") mask as u32, in("edx") (mask >> 32) as u32);
            } else {
                core::arch::asm!("fxrstor64 [{}]", in(reg) self.area);
            }
        }
    }

    fn capacity(&self) -> usize {
        self.layout.size() - 8
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: the area is ours and that long
        unsafe { core::slice::from_raw_parts(self.area, self.layout.size()) }
    }

    fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: as above
        unsafe { core::slice::from_raw_parts_mut(self.area, self.layout.size()) }
    }

    fn word(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.bytes()[at..at + 8].try_into().unwrap())
    }

    /// The image for a signal frame, as Linux lays it out: every component the process may use (`permitted`), with
    /// their size and mask noted in the bytes left to software. `before` is what an i386 frame has in front of it,
    /// which counts to the extended size.
    pub fn signal_image(&mut self, permitted: u64, before: usize) -> &[u8] {
        if cpu::xsave_mask() == 0 {
            return &self.bytes()[..512];
        }
        let mask = permitted & cpu::xsave_mask();
        let size = features::size_of_mask(mask).min(self.capacity());
        let bytes = self.bytes_mut();
        bytes[SOFTWARE..512].fill(0);
        bytes[SOFTWARE..SOFTWARE + 4].copy_from_slice(&MAGIC1.to_le_bytes());
        bytes[SOFTWARE + 4..SOFTWARE + 8].copy_from_slice(&((size + 4 + before) as u32).to_le_bytes());
        bytes[SOFTWARE + 8..SOFTWARE + 16].copy_from_slice(&mask.to_le_bytes());
        bytes[SOFTWARE + 16..SOFTWARE + 20].copy_from_slice(&(size as u32).to_le_bytes());
        bytes[size..size + 4].copy_from_slice(&MAGIC2.to_le_bytes());
        &bytes[..size + 4]
    }

    /// Takes the image of `other`, which may have a smaller area: a copy for `GetThreadContext`.
    pub fn copy_from(&mut self, other: &VectorState) {
        let length = self.capacity().min(other.capacity());
        self.bytes_mut().fill(0);
        self.bytes_mut()[..length].copy_from_slice(&other.bytes()[..length]);
    }

    /// Which states the image holds; the others are initial, whatever its bytes say.
    pub fn present(&self) -> u64 {
        if cpu::xsave_mask() == 0 { 3 } else { self.word(HEADER) }
    }

    /// The x87 and XMM registers in FXSAVE's form.
    pub fn legacy(&self) -> [u8; 512] {
        let mut out: [u8; 512] = self.bytes()[..512].try_into().unwrap();
        if self.present() & 1 == 0 {
            out[..MXCSR].fill(0);
            out[32..160].fill(0);
            out[..2].copy_from_slice(&0x037Fu16.to_le_bytes());
        }
        if self.present() & 2 == 0 {
            out[160..416].fill(0);
        }
        out
    }

    /// The registers of `from` (FXSAVE's form, the x87 registers and as many XMM ones as it has) and `mxcsr`, without
    /// the bits that would fault.
    pub fn set_legacy(&mut self, from: &[u8], mxcsr: u32) {
        let length = from.len().min(416);
        let mxcsr = mxcsr & mxcsr_mask();
        let bytes = self.bytes_mut();
        bytes[..MXCSR].copy_from_slice(&from[..MXCSR]);
        bytes[32..length].copy_from_slice(&from[32..length]);
        bytes[MXCSR..MXCSR + 4].copy_from_slice(&mxcsr.to_le_bytes());
        if cpu::xsave_mask() != 0 {
            bytes[HEADER] |= 3;
        }
    }

    /// The registers of state component `number` (2 and up), if the image holds them.
    pub fn component(&self, number: usize) -> Option<&[u8]> {
        let (at, size) = features::component(number);
        let there = self.present() >> number & 1 != 0 && at + size <= self.capacity();
        there.then(|| &self.bytes()[at..at + size])
    }

    /// Sets the registers of a component, or makes it initial (`data` None); what the area has no room for stays out.
    pub fn set_component(&mut self, number: usize, data: Option<&[u8]>) {
        let (at, size) = features::component(number);
        if cpu::xsave_mask() >> number & 1 == 0 || at + size > self.capacity() {
            return;
        }
        let mut present = self.word(HEADER) & !(1 << number);
        if let Some(data) = data.filter(|d| d.len() == size) {
            self.bytes_mut()[at..at + size].copy_from_slice(data);
            present |= 1 << number;
        }
        self.bytes_mut()[HEADER..HEADER + 8].copy_from_slice(&present.to_le_bytes());
    }

    /// The FXSAVE part of the image; the x87 registers in it are taken by the next restore.
    pub fn legacy_mut(&mut self) -> &mut [u8] {
        if cpu::xsave_mask() != 0 {
            self.bytes_mut()[HEADER] |= 1;
        }
        &mut self.bytes_mut()[..512]
    }

    /// Drops the states of `components` from the image: the next restore makes them initial.
    pub fn forget(&mut self, components: u64) {
        if cpu::xsave_mask() != 0 {
            let present = self.word(HEADER) & !components;
            self.bytes_mut()[HEADER..HEADER + 8].copy_from_slice(&present.to_le_bytes());
        }
    }

    /// Takes the image of a signal frame, which the program may have changed: `read(offset, into)` copies from it
    /// (false: not the program's memory). What the image does not reach, and what would fault in the kernel, stays out.
    pub fn load_image(&mut self, mut read: impl FnMut(u64, &mut [u8]) -> bool) -> bool {
        let capacity = self.capacity();
        self.bytes_mut().fill(0);
        if !read(0, &mut self.bytes_mut()[..512]) {
            return false;
        }
        let mut size = 512;
        if cpu::xsave_mask() != 0 && self.word(SOFTWARE) as u32 == MAGIC1 {
            size = (self.word(SOFTWARE + 16) as u32 as usize).clamp(576, capacity);
            if !read(512, &mut self.bytes_mut()[512..size]) {
                return false;
            }
        }
        self.sanitize(size);
        true
    }

    /// Makes an image of `size` bytes one that the restore instruction accepts: reserved bits of MXCSR and unknown or
    /// compacted states would fault in the kernel.
    fn sanitize(&mut self, size: usize) {
        let allowed = mxcsr_mask();
        let mask = cpu::xsave_mask();
        let full = self.xfd();
        let bytes = self.bytes_mut();
        let mxcsr = u32::from_le_bytes(bytes[MXCSR..MXCSR + 4].try_into().unwrap()) & allowed;
        bytes[MXCSR..MXCSR + 4].copy_from_slice(&mxcsr.to_le_bytes());
        if mask == 0 {
            return;
        }
        // without an extended image only the FXSAVE part counts
        let mut present = if size < 576 {
            3
        } else {
            u64::from_le_bytes(bytes[HEADER..HEADER + 8].try_into().unwrap()) & mask & !full
        };
        for n in 2..64 {
            if present >> n & 1 != 0 && features::size_of_mask(1 << n) > size {
                present &= !(1 << n);
            }
        }
        bytes[HEADER..HEADER + 8].copy_from_slice(&present.to_le_bytes());
        bytes[HEADER + 8..HEADER + 64].fill(0);
    }
}

fn mxcsr_mask() -> u32 {
    let known = MXCSR_ALLOWED.load(Ordering::Relaxed);
    if known != 0 {
        return known;
    }
    #[repr(C, align(16))]
    struct Image([u8; 512]);
    let mut image = Image([0; 512]);
    // SAFETY: 512 bytes, 16 byte aligned
    unsafe { core::arch::asm!("fxsave64 [{}]", in(reg) image.0.as_mut_ptr()) }
    let mask = match u32::from_le_bytes(image.0[28..32].try_into().unwrap()) {
        0 => 0xFFBF,
        mask => mask,
    };
    MXCSR_ALLOWED.store(mask, Ordering::Relaxed);
    mask
}

/// AMD processors restore the last x87 instruction and data address only while an exception is pending: without
/// this, one thread (or guest) would read the addresses of the one before. `scratch` is any readable memory.
///
/// # Safety
/// `scratch` points to 4 readable bytes, and the x87 state is saved (it is changed).
pub unsafe fn forget_x87_pointers(scratch: *const u8) {
    // SAFETY: the caller's promise; the state is loaded anew right after.
    unsafe { core::arch::asm!("fnclex", "emms", "fild dword ptr [{}]", in(reg) scratch, options(nostack, readonly)) }
}

/// Every vector, x87 and tile register as at the start of a program, as Linux gives them to a signal handler (the
/// frame holds what the interrupted code had). The protection keys become the initial ones.
pub fn init_registers() {
    #[repr(C, align(64))]
    struct Initial([u8; 576]);
    // x87 control word and MXCSR with all exceptions masked; the header (XSTATE_BV 0) asks for the initial state
    static INITIAL: Initial = {
        let mut bytes = [0u8; 576];
        (bytes[0], bytes[1]) = (0x7F, 0x03);
        (bytes[MXCSR], bytes[MXCSR + 1]) = (0x80, 0x1F);
        Initial(bytes)
    };
    let image = INITIAL.0.as_ptr();
    let mask = cpu::xsave_mask() & !features::PKRU;
    // SAFETY: an aligned image of the thread's own registers; XRSTOR with a clear XSTATE_BV reads MXCSR alone and
    // does not fault for a component that XFD guards
    unsafe {
        if mask != 0 {
            core::arch::asm!("xrstor64 [{}]", in(reg) image, in("eax") mask as u32, in("edx") (mask >> 32) as u32);
        } else {
            forget_x87_pointers(image);
            core::arch::asm!("fxrstor64 [{}]", in(reg) image);
        }
    }
    if features::protection_keys() {
        features::wrpkru(features::INITIAL_PKRU);
    }
}

impl Drop for VectorState {
    fn drop(&mut self) {
        unsafe { dealloc(self.area, self.layout) }
    }
}
