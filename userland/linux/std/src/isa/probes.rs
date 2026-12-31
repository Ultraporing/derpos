//! One probe per instruction: present in CPUID means it has to run in a program.

use super::{SIGILL, SIGSEGV, in_child, leaf};
use std::arch::asm;

#[repr(C, align(64))]
struct Buffer([u8; 256]);

/// CPUID (leaf, subleaf, register 0 eax to 3 edx, bit).
type Bit = (u32, u32, usize, u32);

fn has((number, sub, register, bit): Bit) -> bool {
    let r = leaf(number, sub);
    [r.eax, r.ebx, r.ecx, r.edx][register] >> bit & 1 != 0
}

/// Instructions on a 64 byte aligned buffer at rsi; rax, rcx, rdx, the flags and the vector registers are theirs.
macro_rules! probe {
    ($($line:literal),+) => {
        || {
            let mut buffer = Buffer([1; 256]);
            // SAFETY: the instructions touch the buffer and the named registers only
            unsafe {
                asm!($($line),+, in("rsi") buffer.0.as_mut_ptr(), out("rax") _, out("rcx") _, out("rdx") _,
                    out("xmm0") _, out("xmm1") _, out("xmm2") _)
            }
        }
    };
}

const PROBES: &[(&str, Bit, fn())] = &[
    ("x87", (1, 0, 3, 0), probe!("fld1", "fstp qword ptr [rsi]")),
    ("mmx", (1, 0, 3, 23), probe!("movq mm0, qword ptr [rsi]", "paddb mm0, mm0", "emms")),
    ("sse", (1, 0, 3, 25), probe!("addps xmm0, xmm1")),
    ("sse2", (1, 0, 3, 26), probe!("paddq xmm0, xmm1")),
    ("sse3", (1, 0, 2, 0), probe!("haddps xmm0, xmm1")),
    ("pclmulqdq", (1, 0, 2, 1), probe!("pclmulqdq xmm0, xmm1, 0")),
    ("ssse3", (1, 0, 2, 9), probe!("pshufb xmm0, xmm1")),
    ("fma", (1, 0, 2, 12), probe!("vfmadd231ps ymm0, ymm1, ymm2")),
    ("cmpxchg16b", (1, 0, 2, 13), probe!("push rbx", "xor ebx, ebx", "lock cmpxchg16b [rsi]", "pop rbx")),
    ("sse4.1", (1, 0, 2, 19), probe!("pmulld xmm0, xmm1")),
    ("sse4.2", (1, 0, 2, 20), probe!("crc32 eax, dword ptr [rsi]")),
    ("movbe", (1, 0, 2, 22), probe!("movbe eax, dword ptr [rsi]")),
    ("popcnt", (1, 0, 2, 23), probe!("popcnt rax, rcx")),
    ("aes", (1, 0, 2, 25), probe!("aesenc xmm0, xmm1")),
    ("xgetbv", (1, 0, 2, 27), probe!("xor ecx, ecx", "xgetbv")),
    ("avx", (1, 0, 2, 28), probe!("vaddps ymm0, ymm1, ymm2")),
    ("f16c", (1, 0, 2, 29), probe!("vcvtps2ph xmm0, ymm1, 0")),
    ("rdrand", (1, 0, 2, 30), probe!("rdrand rax")),
    ("tsc", (1, 0, 3, 4), probe!("rdtsc")),
    ("clflush", (1, 0, 3, 19), probe!("clflush [rsi]")),
    ("fsgsbase", (7, 0, 1, 0), probe!("rdfsbase rax", "rdgsbase rcx", "wrgsbase rcx", "wrfsbase rax")),
    ("bmi1", (7, 0, 1, 3), probe!("andn rax, rcx, rdx", "tzcnt rax, rcx")),
    ("avx2", (7, 0, 1, 5), probe!("vpaddq ymm0, ymm1, ymm2")),
    ("bmi2", (7, 0, 1, 8), probe!("mulx rax, rcx, rdx")),
    ("avx512f", (7, 0, 1, 16), probe!("vpaddq zmm0, zmm1, zmm2", "kmovw k1, eax")),
    ("avx512dq", (7, 0, 1, 17), probe!("vpmullq zmm0, zmm1, zmm2")),
    ("rdseed", (7, 0, 1, 18), probe!("rdseed rax")),
    ("adx", (7, 0, 1, 19), probe!("adcx rax, rcx", "adox rax, rdx")),
    ("clflushopt", (7, 0, 1, 23), probe!("clflushopt [rsi]")),
    ("clwb", (7, 0, 1, 24), probe!("clwb [rsi]")),
    ("sha", (7, 0, 1, 29), probe!("sha256msg1 xmm0, xmm1")),
    ("avx512bw", (7, 0, 1, 30), probe!("vpaddb zmm0, zmm1, zmm2")),
    ("pku", (7, 0, 2, 4), probe!("xor ecx, ecx", "rdpkru", "xor edx, edx", "wrpkru")),
    (
        "waitpkg",
        (7, 0, 2, 5),
        probe!("umonitor rsi", "rdtsc", "add eax, 1000", "adc edx, 0", "xor ecx, ecx", "umwait ecx", "tpause ecx"),
    ),
    ("gfni", (7, 0, 2, 8), probe!("gf2p8mulb xmm0, xmm1")),
    ("vaes", (7, 0, 2, 9), probe!("vaesenc ymm0, ymm1, ymm2")),
    ("vpclmulqdq", (7, 0, 2, 10), probe!("vpclmulqdq ymm0, ymm1, ymm2, 0")),
    ("rdpid", (7, 0, 2, 22), probe!("rdpid rax")),
    ("cldemote", (7, 0, 2, 25), probe!("cldemote [rsi]")),
    ("movdiri", (7, 0, 2, 27), probe!("movdiri dword ptr [rsi], eax")),
    ("movdir64b", (7, 0, 2, 28), probe!("mov rax, rsi", "add rax, 64", "movdir64b rax, [rsi]")),
    ("serialize", (7, 0, 3, 14), probe!("serialize")),
    ("lzcnt", (0x8000_0001, 0, 2, 5), probe!("lzcnt rax, rcx")),
    ("sse4a", (0x8000_0001, 0, 2, 6), probe!("extrq xmm0, 8, 8")),
    ("prefetchw", (0x8000_0001, 0, 2, 8), probe!("prefetchw [rsi]")),
    ("rdtscp", (0x8000_0001, 0, 3, 27), probe!("rdtscp")),
    ("3dnow", (0x8000_0001, 0, 3, 31), probe!("pfadd mm0, mm1", "femms")),
    ("clzero", (0x8000_0008, 0, 1, 0), probe!("mov rax, rsi", "clzero")),
];

/// The number of failures.
pub fn run() -> u32 {
    let mut failed = 0;
    let mut ran = Vec::new();
    for &(name, bit, act) in PROBES {
        // (pku is named by OSPKE: the system has switched it on)
        if !has(bit) {
            continue;
        }
        match in_child(act) {
            0 => ran.push(name),
            signal => {
                println!("isa: {name} FAIL signal {signal}");
                failed += 1;
            }
        }
    }
    println!("isa: ran {}", ran.join(" "));
    // performance counters stay the system's: a fault, as on Linux without a perf event
    let pmc = in_child(probe!("xor ecx, ecx", "rdpmc"));
    println!("isa: rdpmc refused {}", pmc == SIGSEGV);
    // what the processor does not have faults as an unknown instruction
    if !has((7, 0, 1, 0)) {
        let absent = in_child(probe!("rdfsbase rax"));
        println!("isa: fsgsbase absent {}", absent == SIGILL);
    }
    failed + u32::from(pmc != SIGSEGV)
}
