//! SHA-256 with the SHA extensions (`sha256rnds2`, `sha256msg1`, `sha256msg2`). Two rounds per instruction; the
//! message schedule runs in the vector unit too. Software twin: `crypto::sha256`.
//!
//! The vector code is assembly text, not `core::arch` intrinsics: the kernel target forbids the `sse` target feature
//! (LLVM cannot generate vector code for the soft-float ABI), but the assembler accepts every instruction. The routine
//! must run inside `simd::with_simd`.

use super::simd;
use crate::crypto::sha256::{K, compress_soft};
use core::arch::naked_asm;

const BLOCK: usize = 64;

/// From this many blocks on the guard (save/restore of the vector state) pays off; smaller inputs stay scalar.
const MIN_BLOCKS: usize = 8;

/// Processes whole blocks into `state`: the SHA extensions when the CPU has them and the input is long enough,
/// otherwise the portable code. This is what `crypto::sha256` calls.
pub fn compress_blocks(state: &mut [u32; 8], blocks: &[[u8; BLOCK]]) {
    if blocks.len() >= MIN_BLOCKS && super::sha() {
        for chunk in blocks.chunks(simd::CHUNK / BLOCK) {
            // SAFETY: `super::sha()` checked SHA, SSSE3 and SSE4.1; the guard saves the vector registers.
            simd::with_simd(|| unsafe { compress_ni(state, chunk) });
        }
    } else {
        for block in blocks {
            compress_soft(state, block);
        }
    }
}

/// Key stretching: `rounds` times the SHA-256 of the padded `blocks` (from the initial state each time), and `next`
/// turns each digest into the blocks of the next round. With the SHA extensions in regions of `REGION` rounds
/// (interrupts are off for one region), otherwise in software. `next` must not use vector registers (compiled
/// kernel code never does).
pub fn stretch<const N: usize>(
    blocks: &mut [[u8; BLOCK]; N],
    rounds: u64,
    mut next: impl FnMut(&mut [[u8; BLOCK]; N], [u32; 8]),
) {
    const REGION: u64 = 256;
    let initial = crate::crypto::sha256::H;
    let mut done = 0;
    while done < rounds {
        let n = (rounds - done).min(REGION);
        if super::sha() {
            // SAFETY: `super::sha()` checked SHA, SSSE3 and SSE4.1; the guard saves the vector registers.
            simd::with_simd(|| {
                for _ in 0..n {
                    let mut state = initial;
                    unsafe { compress_ni(&mut state, blocks) };
                    next(blocks, state);
                }
            });
        } else {
            for _ in 0..n {
                let mut state = initial;
                blocks.iter().for_each(|b| compress_soft(&mut state, b));
                next(blocks, state);
            }
        }
        done += n;
    }
}

/// Safe-slice wrapper around the routine.
///
/// # Safety
/// The CPU has SHA, SSSE3 and SSE4.1, and the call runs inside `simd::with_simd`.
unsafe fn compress_ni(state: &mut [u32; 8], chunk: &[[u8; BLOCK]]) {
    if chunk.is_empty() {
        return;
    }
    // SAFETY: the routine reads/writes 32 bytes at `state` (8 words), reads `chunk.len()` * 64 bytes at the data
    // pointer and 256 bytes at `K` (64 words), all unaligned accesses; the caller guarantees the CPU features.
    unsafe { sha256_ni(state.as_mut_ptr(), chunk.as_ptr() as *const u8, chunk.len(), K.as_ptr()) }
}

/// `rcx` state (8 words), `rdx` data, `r8` number of blocks (at least 1), `r9` the round constants.
/// xmm1/xmm2: ABEF/CDGH, xmm3-6: the sliding message words, xmm7: round constants, xmm8/9: state at block start,
/// xmm10: byte order mask.
#[unsafe(naked)]
unsafe extern "win64" fn sha256_ni(state: *mut u32, data: *const u8, blocks: usize, k: *const u32) {
    naked_asm!(
        ".macro SHA_RND4 off, cur",
        "movdqa xmm0, \\cur",
        // loaded on its own: a memory operand of `paddd` must be aligned to 16 bytes, `K` is not
        "movdqu xmm7, xmmword ptr [r9 + \\off]",
        "paddd xmm0, xmm7",
        "sha256rnds2 xmm2, xmm1, xmm0",
        "pshufd xmm0, xmm0, 0x0E",
        "sha256rnds2 xmm1, xmm2, xmm0",
        ".endm",
        // the next four schedule words, replacing `cur`
        ".macro SHA_SCHED cur, w1, w2, w3",
        "movdqa xmm11, \\w3",
        "palignr xmm11, \\w2, 4",
        "sha256msg1 \\cur, \\w1",
        "paddd \\cur, xmm11",
        "sha256msg2 \\cur, \\w3",
        ".endm",
        ".macro SHA_QUAD o, s",
        "SHA_RND4 \\o, xmm3",
        ".if \\s",
        "SHA_SCHED xmm3, xmm4, xmm5, xmm6",
        ".endif",
        "SHA_RND4 \\o + 16, xmm4",
        ".if \\s",
        "SHA_SCHED xmm4, xmm5, xmm6, xmm3",
        ".endif",
        "SHA_RND4 \\o + 32, xmm5",
        ".if \\s",
        "SHA_SCHED xmm5, xmm6, xmm3, xmm4",
        ".endif",
        "SHA_RND4 \\o + 48, xmm6",
        ".if \\s",
        "SHA_SCHED xmm6, xmm3, xmm4, xmm5",
        ".endif",
        ".endm",
        "movdqu xmm1, xmmword ptr [rcx]",      // DCBA
        "movdqu xmm2, xmmword ptr [rcx + 16]", // HGFE
        "pshufd xmm1, xmm1, 0xB1",             // CDAB
        "pshufd xmm2, xmm2, 0x1B",             // EFGH
        "movdqa xmm3, xmm1",
        "palignr xmm1, xmm2, 8",    // ABEF
        "pblendw xmm2, xmm3, 0xF0", // CDGH
        "mov rax, 0x0405060700010203",
        "movq xmm10, rax",
        "mov rax, 0x0C0D0E0F08090A0B",
        "pinsrq xmm10, rax, 1",
        "2:",
        "movdqa xmm8, xmm1",
        "movdqa xmm9, xmm2",
        "movdqu xmm3, xmmword ptr [rdx]",
        "movdqu xmm4, xmmword ptr [rdx + 16]",
        "movdqu xmm5, xmmword ptr [rdx + 32]",
        "movdqu xmm6, xmmword ptr [rdx + 48]",
        "pshufb xmm3, xmm10",
        "pshufb xmm4, xmm10",
        "pshufb xmm5, xmm10",
        "pshufb xmm6, xmm10",
        "SHA_QUAD 0, 1",
        "SHA_QUAD 64, 1",
        "SHA_QUAD 128, 1",
        "SHA_QUAD 192, 0",
        "paddd xmm1, xmm8",
        "paddd xmm2, xmm9",
        "add rdx, 64",
        "dec r8",
        "jnz 2b",
        "pshufd xmm1, xmm1, 0x1B", // FEBA
        "pshufd xmm2, xmm2, 0xB1", // DCHG
        "movdqa xmm3, xmm1",
        "pblendw xmm1, xmm2, 0xF0", // DCBA
        "palignr xmm2, xmm3, 8",    // HGFE
        "movdqu xmmword ptr [rcx], xmm1",
        "movdqu xmmword ptr [rcx + 16], xmm2",
        ".purgem SHA_QUAD",
        ".purgem SHA_SCHED",
        ".purgem SHA_RND4",
        "ret",
    )
}

/// Hardware and software agree on random states for many block counts, unaligned input, and on the known digest of
/// "abc" through the dispatching `sha256`.
pub fn selftest() -> bool {
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let data: alloc::vec::Vec<u8> = (0..70 * BLOCK + 16).map(|_| (next() >> 24) as u8).collect();
    for offset in [0usize, 1, 3, 7, 15] {
        for count in (0..=9).chain([31, 63, 64, 65, 66, 69, 70]) {
            let bytes = &data[offset..offset + count * BLOCK];
            let blocks = bytes.as_chunks::<BLOCK>().0;
            let mut soft = [0u32; 8].map(|_| next() as u32);
            let mut hard = soft;
            for block in blocks {
                compress_soft(&mut soft, block);
            }
            for chunk in blocks.chunks(simd::CHUNK / BLOCK) {
                // SAFETY: the caller of `selftest` checked `super::sha()`.
                simd::with_simd(|| unsafe { compress_ni(&mut hard, chunk) });
            }
            if soft != hard {
                return false;
            }
        }
    }
    let abc = crate::crypto::sha256::sha256(b"abc");
    abc[..4] == [0xBA, 0x78, 0x16, 0xBF] && abc[28..] == [0xF2, 0x00, 0x15, 0xAD]
}
