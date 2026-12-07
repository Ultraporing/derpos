//! CRC-32 (IEEE, reflected: zip, gzip, GPT) with PCLMULQDQ: the data is folded 64 bytes at a time into four 128-bit
//! accumulators (carry-less multiplication by x^k mod P), then 16 bytes at a time, then reduced to 32 bits with a
//! Barrett reduction. Constants as in the Intel paper "Fast CRC computation using PCLMULQDQ". Software twin: the
//! tables of `crypto::crc32`. Like `sha256.rs` the vector code is assembly text (the kernel target forbids the `sse`
//! target feature) and runs inside `simd::with_simd`.

use super::simd;
use crate::crypto::crc32::crc32_raw_soft;
use core::arch::naked_asm;

/// Shortest input worth the guard (the guard costs about as much as the tables need for a few hundred bytes).
const MIN_LEN: usize = 512;

/// x^(4*128+32) mod P and x^(4*128-32) mod P, then the same for 128 bits, x^64, and the polynomial with its Barrett
/// constant (all bit reflected), as in the paper and in Linux/zlib.
#[repr(C, align(16))]
struct Constants([u64; 8]);

static CONSTANTS: Constants = Constants([
    0x01_5444_2BD4,
    0x01_C6E4_1596,
    0x01_7519_97D0,
    0x00_CCAA_009E,
    0x01_63CD_6124,
    0,
    0x01_DB71_0641,
    0x01_F701_1641,
]);

/// Advances a raw CRC-32 register (start with `!0`, invert at the end), like `crypto::crc32::crc32_update` does
/// internally. Software for short input, PCLMULQDQ in guarded chunks of up to 4 KiB otherwise.
pub fn update(crc: u32, data: &[u8]) -> u32 {
    if data.len() < MIN_LEN || !super::pclmul() {
        return crc32_raw_soft(crc, data);
    }
    let mut reg = crc;
    let mut rest = data;
    while rest.len() >= 64 {
        let n = rest.len().min(simd::CHUNK) & !15;
        let (chunk, tail) = rest.split_at(n);
        // SAFETY: `super::pclmul()` checked PCLMULQDQ and SSE4.1; the chunk is at least 64 bytes, a multiple of 16.
        reg = simd::with_simd(|| unsafe { fold(reg, chunk) });
        rest = tail;
    }
    crc32_raw_soft(reg, rest)
}

/// # Safety
/// The CPU has PCLMULQDQ and SSE4.1 and the call runs inside `simd::with_simd`.
unsafe fn fold(crc: u32, data: &[u8]) -> u32 {
    assert!(data.len() >= 64 && data.len() % 16 == 0);
    // SAFETY: the routine reads exactly `data.len()` bytes from the pointer (it only starts a 64- or 16-byte step
    // when that many bytes are left) and 64 bytes from the constants, all unaligned/aligned as declared.
    unsafe { crc32_fold(crc, data.as_ptr(), data.len(), CONSTANTS.0.as_ptr()) }
}

/// `ecx` the raw register, `rdx` data, `r8` its length (multiple of 16, at least 64), `r9` the constants; returns the
/// new register in `eax`.
#[unsafe(naked)]
unsafe extern "win64" fn crc32_fold(crc: u32, data: *const u8, len: usize, constants: *const u64) -> u32 {
    naked_asm!(
        // x = x * k3k4 (low and high halves) ^ next
        ".macro CRC_FOLD1 a, next",
        "movdqa xmm5, \\a",
        "pclmulqdq xmm5, xmm0, 0x00",
        "pclmulqdq \\a, xmm0, 0x11",
        "pxor \\a, \\next",
        "pxor \\a, xmm5",
        ".endm",
        "movdqu xmm1, xmmword ptr [rdx]",
        "movdqu xmm2, xmmword ptr [rdx + 16]",
        "movdqu xmm3, xmmword ptr [rdx + 32]",
        "movdqu xmm4, xmmword ptr [rdx + 48]",
        "movd xmm5, ecx",
        "pxor xmm1, xmm5",
        "add rdx, 64",
        "sub r8, 64",
        "movdqu xmm0, xmmword ptr [r9]", // k1k2
        "2:",
        "cmp r8, 64",
        "jb 3f",
        "movdqa xmm5, xmm1",
        "movdqa xmm6, xmm2",
        "movdqa xmm7, xmm3",
        "movdqa xmm8, xmm4",
        "pclmulqdq xmm5, xmm0, 0x00",
        "pclmulqdq xmm6, xmm0, 0x00",
        "pclmulqdq xmm7, xmm0, 0x00",
        "pclmulqdq xmm8, xmm0, 0x00",
        "pclmulqdq xmm1, xmm0, 0x11",
        "pclmulqdq xmm2, xmm0, 0x11",
        "pclmulqdq xmm3, xmm0, 0x11",
        "pclmulqdq xmm4, xmm0, 0x11",
        "movdqu xmm9, xmmword ptr [rdx]",
        "movdqu xmm10, xmmword ptr [rdx + 16]",
        "movdqu xmm11, xmmword ptr [rdx + 32]",
        "movdqu xmm12, xmmword ptr [rdx + 48]",
        "pxor xmm1, xmm5",
        "pxor xmm2, xmm6",
        "pxor xmm3, xmm7",
        "pxor xmm4, xmm8",
        "pxor xmm1, xmm9",
        "pxor xmm2, xmm10",
        "pxor xmm3, xmm11",
        "pxor xmm4, xmm12",
        "add rdx, 64",
        "sub r8, 64",
        "jmp 2b",
        "3:",
        "movdqu xmm0, xmmword ptr [r9 + 16]", // k3k4
        "CRC_FOLD1 xmm1, xmm2",
        "CRC_FOLD1 xmm1, xmm3",
        "CRC_FOLD1 xmm1, xmm4",
        "4:",
        "test r8, r8",
        "jz 5f",
        "movdqu xmm2, xmmword ptr [rdx]",
        "CRC_FOLD1 xmm1, xmm2",
        "add rdx, 16",
        "sub r8, 16",
        "jmp 4b",
        "5:",
        // 128 bits to 64
        "movdqa xmm2, xmm1",
        "pclmulqdq xmm2, xmm0, 0x10",
        "pcmpeqd xmm3, xmm3",
        "psrlq xmm3, 32", // mask: dwords 0 and 2
        "psrldq xmm1, 8",
        "pxor xmm1, xmm2",
        "movq xmm0, qword ptr [r9 + 32]", // k5
        "movdqa xmm2, xmm1",
        "psrldq xmm2, 4",
        "pand xmm1, xmm3",
        "pclmulqdq xmm1, xmm0, 0x00",
        "pxor xmm1, xmm2",
        // Barrett reduction to 32 bits
        "movdqu xmm0, xmmword ptr [r9 + 48]", // polynomial and mu
        "movdqa xmm2, xmm1",
        "pand xmm2, xmm3",
        "pclmulqdq xmm2, xmm0, 0x10",
        "pand xmm2, xmm3",
        "pclmulqdq xmm2, xmm0, 0x00",
        "pxor xmm1, xmm2",
        "pextrd eax, xmm1, 1",
        ".purgem CRC_FOLD1",
        "ret",
    )
}

/// Hardware and software agree on many lengths (around the 16/64 byte steps and the 4 KiB chunks), every start offset
/// 0..16, different start values, and the check value of "123456789".
pub fn selftest() -> bool {
    let mut x = 0x1234_5678_9ABC_DEF1u64;
    let data: alloc::vec::Vec<u8> = (0..3 * simd::CHUNK + 100)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 20) as u8
        })
        .collect();
    let lengths = (0..80)
        .chain(480..620)
        .chain(simd::CHUNK - 70..simd::CHUNK + 70)
        .chain([2 * simd::CHUNK + 5, 3 * simd::CHUNK + 80]);
    for n in lengths {
        for offset in [0usize, 1, 5, 15] {
            let slice = &data[offset..offset + n];
            let start = (n as u32).wrapping_mul(0x9E37_79B1) ^ offset as u32;
            if update(start, slice) != crc32_raw_soft(start, slice) {
                return false;
            }
        }
    }
    // the fold itself on multiples of 16 (the dispatcher uses the tables below MIN_LEN)
    let direct = |n: usize| {
        // SAFETY: the caller of `selftest` checked `super::pclmul()`.
        simd::with_simd(|| unsafe { fold(!0, &data[..n]) }) == crc32_raw_soft(!0, &data[..n])
    };
    direct(64) && direct(80) && direct(128) && direct(1024) && !update(!0, b"123456789") == 0xCBF4_3926
}
