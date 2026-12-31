//! What programs are told about the processor, beside CPUID itself: Linux' hardware capability words and the flags of
//! `/proc/cpuinfo`, and Windows' `IsProcessorFeaturePresent`. A feature that needs the system is named only when
//! DerpOS has switched it on.

use super::features::{self, TILE_DATA, leaf, xsave_mask};
use alloc::string::String;

/// `AT_HWCAP` on x86: CPUID 1, EDX.
pub fn hwcap() -> u32 {
    leaf(1, 0).edx
}

/// `AT_HWCAP2`: bit 1 says that FSGSBASE is on.
pub fn hwcap2() -> u32 {
    u32::from(features::fsgsbase()) << 1
}

/// CPUID words by the leaf, subleaf and register that hold them.
#[derive(Clone, Copy)]
enum Word {
    Edx1,
    Ecx1,
    Ebx7,
    Ecx7,
    Edx7,
    Eax71,
    Ecx8,
    Edx8,
    Ebx88,
    Eax13,
}

use Word::*;

fn word(which: Word) -> u32 {
    match which {
        Edx1 => leaf(1, 0).edx,
        Ecx1 => leaf(1, 0).ecx,
        Ebx7 => leaf(7, 0).ebx,
        Ecx7 => leaf(7, 0).ecx,
        Edx7 => leaf(7, 0).edx,
        Eax71 => leaf(7, 1).eax,
        Ecx8 => leaf(0x8000_0001, 0).ecx,
        Edx8 => leaf(0x8000_0001, 0).edx,
        Ebx88 => leaf(0x8000_0008, 0).ebx,
        Eax13 => leaf(0xD, 1).eax,
    }
}

/// Linux' names of the features a program can use.
const LINUX: &[(&str, Word, u32)] = &[
    ("fpu", Edx1, 0),
    ("tsc", Edx1, 4),
    ("cx8", Edx1, 8),
    ("cmov", Edx1, 15),
    ("clflush", Edx1, 19),
    ("mmx", Edx1, 23),
    ("fxsr", Edx1, 24),
    ("sse", Edx1, 25),
    ("sse2", Edx1, 26),
    ("syscall", Edx8, 11),
    ("nx", Edx8, 20),
    ("mmxext", Edx8, 22),
    ("rdtscp", Edx8, 27),
    ("lm", Edx8, 29),
    ("3dnowext", Edx8, 30),
    ("3dnow", Edx8, 31),
    ("pni", Ecx1, 0),
    ("pclmulqdq", Ecx1, 1),
    ("ssse3", Ecx1, 9),
    ("fma", Ecx1, 12),
    ("cx16", Ecx1, 13),
    ("sse4_1", Ecx1, 19),
    ("sse4_2", Ecx1, 20),
    ("movbe", Ecx1, 22),
    ("popcnt", Ecx1, 23),
    ("aes", Ecx1, 25),
    ("xsave", Ecx1, 26),
    ("avx", Ecx1, 28),
    ("f16c", Ecx1, 29),
    ("rdrand", Ecx1, 30),
    ("lahf_lm", Ecx8, 0),
    ("abm", Ecx8, 5),
    ("sse4a", Ecx8, 6),
    ("misalignsse", Ecx8, 7),
    ("3dnowprefetch", Ecx8, 8),
    ("xop", Ecx8, 11),
    ("fma4", Ecx8, 16),
    ("mwaitx", Ecx8, 29),
    ("fsgsbase", Ebx7, 0),
    ("bmi1", Ebx7, 3),
    ("avx2", Ebx7, 5),
    ("bmi2", Ebx7, 8),
    ("erms", Ebx7, 9),
    ("rtm", Ebx7, 11),
    ("avx512f", Ebx7, 16),
    ("avx512dq", Ebx7, 17),
    ("rdseed", Ebx7, 18),
    ("adx", Ebx7, 19),
    ("avx512ifma", Ebx7, 21),
    ("clflushopt", Ebx7, 23),
    ("clwb", Ebx7, 24),
    ("avx512cd", Ebx7, 28),
    ("sha_ni", Ebx7, 29),
    ("avx512bw", Ebx7, 30),
    ("avx512vl", Ebx7, 31),
    ("avx512vbmi", Ecx7, 1),
    ("pku", Ecx7, 3),
    ("waitpkg", Ecx7, 5),
    ("avx512_vbmi2", Ecx7, 6),
    ("gfni", Ecx7, 8),
    ("vaes", Ecx7, 9),
    ("vpclmulqdq", Ecx7, 10),
    ("avx512_vnni", Ecx7, 11),
    ("avx512_bitalg", Ecx7, 12),
    ("avx512_vpopcntdq", Ecx7, 14),
    ("rdpid", Ecx7, 22),
    ("cldemote", Ecx7, 25),
    ("movdiri", Ecx7, 27),
    ("movdir64b", Ecx7, 28),
    ("fsrm", Edx7, 4),
    ("serialize", Edx7, 14),
    ("tsxldtrk", Edx7, 16),
    ("amx_bf16", Edx7, 22),
    ("avx512_fp16", Edx7, 23),
    ("amx_tile", Edx7, 24),
    ("amx_int8", Edx7, 25),
    ("avx_vnni", Eax71, 4),
    ("avx512_bf16", Eax71, 5),
    ("clzero", Ebx88, 0),
    ("rdpru", Ebx88, 4),
    ("xsaveopt", Eax13, 0),
    ("xsavec", Eax13, 1),
    ("xfd", Eax13, 4),
];

/// The `flags` line of `/proc/cpuinfo`.
pub fn linux_flags() -> String {
    let mut out = String::new();
    for &(name, register, bit) in LINUX {
        let off = match name {
            "fsgsbase" => !features::fsgsbase(),
            "pku" => !features::protection_keys(),
            _ => name.starts_with("amx") && xsave_mask() & TILE_DATA == 0,
        };
        if !off && word(register) >> bit & 1 != 0 {
            out.push_str(name);
            out.push(' ');
        }
    }
    if features::protection_keys() {
        out.push_str("ospke ");
    }
    out.pop();
    out
}

/// `IsProcessorFeaturePresent` with Windows' numbers (PF_*). `wide`: a 64 bit program asks.
/// FASTFAIL (23) stays off: `__fastfail` is no exit of its own here, and `abort` ends with code 3 without it.
pub fn windows_feature(number: u32, wide: bool) -> bool {
    let has = |register: Word, bit: u32| word(register) >> bit & 1 != 0;
    let avx = xsave_mask() & 4 != 0;
    match number {
        2 => has(Edx1, 8),       // COMPARE_EXCHANGE_DOUBLE
        3 => has(Edx1, 23),      // MMX
        6 => has(Edx1, 25),      // SSE
        7 => has(Edx8, 31),      // 3DNOW
        8 => has(Edx1, 4),       // RDTSC
        9 => has(Edx1, 6),       // PAE
        10 => has(Edx1, 26),     // SSE2
        12 => has(Edx8, 20),     // NX
        13 => has(Ecx1, 0),      // SSE3
        14 => has(Ecx1, 13),     // COMPARE_EXCHANGE128
        17 => xsave_mask() != 0, // XSAVE
        22 => wide && features::fsgsbase(),
        28 => has(Ecx1, 30), // RDRAND
        32 => has(Edx8, 27), // RDTSCP
        33 => has(Ecx7, 22), // RDPID
        36 => has(Ecx1, 9),  // SSSE3
        37 => has(Ecx1, 19), // SSE4.1
        38 => has(Ecx1, 20), // SSE4.2
        39 => avx && has(Ecx1, 28),
        40 => avx && has(Ebx7, 5),
        41 => xsave_mask() & 0xE0 == 0xE0 && has(Ebx7, 16),
        42 => has(Ebx7, 9), // ERMS
        _ => false,
    }
}
