//! The AES instructions (`aesenc`, `aesdec`). Software twin and key schedule: `crypto::aes`. Assembly text for the
//! same reason as `sha256.rs`; it runs inside `simd::with_simd`.

use super::simd;
use core::arch::naked_asm;

const BLOCK: usize = 16;

/// Runs the cipher over the blocks. False (nothing done) when the CPU has no AES instructions.
pub fn run(keys: &[[u8; BLOCK]], blocks: &mut [[u8; BLOCK]], encrypt: bool) -> bool {
    if !super::aes_ni() || keys.len() < 2 {
        return false;
    }
    for chunk in blocks.chunks_mut(simd::CHUNK / BLOCK) {
        if chunk.is_empty() {
            continue;
        }
        let (k, d, n, rounds) = (keys.as_ptr().cast(), chunk.as_mut_ptr().cast(), chunk.len(), keys.len() - 1);
        // SAFETY: `aes_ni()` checked the instructions, the guard saves the vector registers; the routines read
        // `rounds + 1` keys and read and write `n` blocks, all inside the slices.
        simd::with_simd(|| unsafe { if encrypt { encrypt_ni(k, d, n, rounds) } else { decrypt_ni(k, d, n, rounds) } });
    }
    true
}

/// `rcx` round keys, `rdx` blocks, `r8` number of blocks (at least 1), `r9` rounds.
macro_rules! cipher {
    ($name:ident, $round:literal, $last:literal) => {
        #[unsafe(naked)]
        unsafe extern "win64" fn $name(keys: *const u8, blocks: *mut u8, count: usize, rounds: usize) {
            naked_asm!(
                "shl r9, 4",
                "2:",
                "movdqu xmm0, xmmword ptr [rdx]",
                "movdqu xmm1, xmmword ptr [rcx]",
                "pxor xmm0, xmm1",
                "mov rax, 16",
                "3:",
                "movdqu xmm1, xmmword ptr [rcx + rax]",
                concat!($round, " xmm0, xmm1"),
                "add rax, 16",
                "cmp rax, r9",
                "jb 3b",
                "movdqu xmm1, xmmword ptr [rcx + r9]",
                concat!($last, " xmm0, xmm1"),
                "movdqu xmmword ptr [rdx], xmm0",
                "add rdx, 16",
                "dec r8",
                "jnz 2b",
                "ret",
            )
        }
    };
}

cipher!(encrypt_ni, "aesenc", "aesenclast");
cipher!(decrypt_ni, "aesdec", "aesdeclast");
