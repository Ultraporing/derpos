//! The kernel's `crypto/` (certificates, decompressors) built for the host, from the same source files. It runs
//! `cargo +nightly fuzz run <target>` in CI (.github/workflows/fuzz.yml).

extern crate alloc;

#[path = "../../kernel/src/crypto/mod.rs"]
pub mod crypto;
#[path = "../../kernel/src/hw/mod.rs"]
pub mod hw;

/// What `hw/simd.rs` asks of the kernel's `cpu` module. A host process has no interrupts to mask, and a mask of 0
/// makes it save the registers with `fxsave64`.
pub mod cpu {
    pub fn xsave_mask() -> u64 {
        0
    }
    pub fn xsave_size() -> usize {
        0
    }
    pub fn interrupts_enabled() -> bool {
        false
    }
    pub fn cli() {}
    pub fn sti() {}
    pub mod features {
        pub const KERNEL_VECTORS: u64 = 0xE7;
        pub fn size_of_mask(_mask: u64) -> usize {
            0
        }
    }
}
