//! `cpuinfo`: the processor, the instruction set extensions it has, the vector state DerpOS saves for programs and what
//! DerpOS itself uses. Programs see the same features through CPUID.

use crate::{cpu, hw, println};
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::x86_64::{__cpuid, __cpuid_count, CpuidResult};

#[derive(Clone, Copy)]
enum Register {
    /// CPUID leaf 1.
    Ecx1,
    Edx1,
    /// Leaf 7, subleaf 0.
    Ebx7,
    Ecx7,
    Edx7,
    /// Leaf 0x8000_0001.
    Ecx8,
    Edx8,
}

use Register::*;

const FEATURES: [(&str, Register, u32); 33] = [
    ("x87", Edx1, 0),
    ("MMX", Edx1, 23),
    ("SSE", Edx1, 25),
    ("SSE2", Edx1, 26),
    ("SSE3", Ecx1, 0),
    ("PCLMULQDQ", Ecx1, 1),
    ("VMX", Ecx1, 5),
    ("SSSE3", Ecx1, 9),
    ("FMA", Ecx1, 12),
    ("SSE4.1", Ecx1, 19),
    ("SSE4.2", Ecx1, 20),
    ("POPCNT", Ecx1, 23),
    ("AES", Ecx1, 25),
    ("AVX", Ecx1, 28),
    ("F16C", Ecx1, 29),
    ("RDRAND", Ecx1, 30),
    ("BMI1", Ebx7, 3),
    ("AVX2", Ebx7, 5),
    ("BMI2", Ebx7, 8),
    ("AVX-512F", Ebx7, 16),
    ("RDSEED", Ebx7, 18),
    ("ADX", Ebx7, 19),
    ("SHA", Ebx7, 29),
    ("AVX-512BW", Ebx7, 30),
    ("AVX-512VL", Ebx7, 31),
    ("VAES", Ecx7, 9),
    ("VPCLMULQDQ", Ecx7, 10),
    ("AMX", Edx7, 24),
    ("SVM", Ecx8, 2),
    ("SSE4a", Ecx8, 6),
    ("MMX-ext", Edx8, 22),
    ("3DNow!-ext", Edx8, 30),
    ("3DNow!", Edx8, 31),
];

fn leaf(number: u32, highest: u32) -> CpuidResult {
    // a leaf above the highest one gives the values of another on Intel
    if number <= highest { __cpuid_count(number, 0) } else { CpuidResult { eax: 0, ebx: 0, ecx: 0, edx: 0 } }
}

/// The text CPUID gives in groups of four bytes, up to the first zero.
fn text(words: &[u32]) -> String {
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).take_while(|&b| b != 0).collect();
    String::from(String::from_utf8_lossy(&bytes).trim())
}

pub fn cpuinfo() {
    let basic = __cpuid(0);
    let extended = __cpuid(0x8000_0000).eax;
    let one = leaf(1, basic.eax);
    let seven = leaf(7, basic.eax);
    let high = if extended >= 0x8000_0001 { __cpuid(0x8000_0001) } else { leaf(1, 0) };

    let vendor = text(&[basic.ebx, basic.edx, basic.ecx]);
    let brand: Vec<u32> = (0x8000_0002..=0x8000_0004u32)
        .filter(|&n| n <= extended)
        .flat_map(|n| {
            let r = __cpuid(n);
            [r.eax, r.ebx, r.ecx, r.edx]
        })
        .collect();
    // the extended family and model count only for the families that use them
    let (family, model) = (one.eax >> 8 & 0xF, one.eax >> 4 & 0xF);
    let model = if family == 6 || family == 15 { model | (one.eax >> 16 & 0xF) << 4 } else { model };
    let family = if family == 15 { family + (one.eax >> 20 & 0xFF) } else { family };
    println!("processor: {}", text(&brand));
    println!("vendor: {vendor}, family {family}, model {model}, stepping {}", one.eax & 0xF);

    let has = |register: Register, bit: u32| {
        let value = match register {
            Ecx1 => one.ecx,
            Edx1 => one.edx,
            Ebx7 => seven.ebx,
            Ecx7 => seven.ecx,
            Edx7 => seven.edx,
            Ecx8 => high.ecx,
            Edx8 => high.edx,
        };
        value >> bit & 1 != 0
    };
    let present: Vec<&str> = FEATURES.iter().filter(|f| has(f.1, f.2)).map(|f| f.0).collect();
    println!("instructions: {}", present.join(" "));
    println!("saved for programs: {}", cpu::vector_text());
    let used = [
        ("crc32 (SSE4.2)", hw::sse42()),
        ("CRC folding (PCLMULQDQ)", hw::pclmul()),
        ("SHA-256 (SHA)", hw::sha()),
        ("AES (AES-NI)", hw::aes_ni()),
        ("random numbers (RDRAND/RDSEED)", has(Ecx1, 30) || has(Ebx7, 18)),
    ];
    let used: Vec<&str> = used.iter().filter(|u| u.1).map(|u| u.0).collect();
    println!("used by DerpOS: {}", if used.is_empty() { String::from("none") } else { used.join(", ") });
    if has(Edx7, 24) {
        println!("not yet: AMX (its tile registers are not saved for programs)");
    }
}
