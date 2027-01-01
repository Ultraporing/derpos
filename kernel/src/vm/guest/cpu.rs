//! What the guest learns about its processor: CPUID shows only features whose state is private to the guest (an allow
//! list), and the model specific registers that the hardware does not swap are answered by the host. The vector state
//! the guest may switch on (XCR0) is x87, SSE, AVX, AVX-512, the protection keys' PKRU and AMX's tiles (with XFD), which `Control` swaps.

use super::vcpu::Vcpu;
use crate::cpu::{features, xsave_mask};
use core::arch::x86_64::__cpuid_count;

/// Leaf 1, edx: FPU VME DE PSE TSC MSR PAE CX8 APIC SEP PGE CMOV PAT PSE36 CLFSH MMX FXSR SSE SSE2. Not: MTRR, MCA.
const BASIC_EDX: u32 = bits(&[0, 1, 2, 3, 4, 5, 6, 8, 9, 11, 13, 15, 16, 17, 19, 23, 24, 25, 26]);
/// Leaf 1, ecx: SSE3 PCLMUL SSSE3 CX16 SSE4.1 SSE4.2 MOVBE POPCNT AES RDRAND. Not: MONITOR, x2APIC.
const BASIC_ECX: u32 = bits(&[0, 1, 9, 13, 19, 20, 22, 23, 25, 30]);
/// Leaf 1 and 0x80000001, edx, for a firmware guest: MCE MTRR MCA (no banks), which Windows insists on.
const PC_EDX: u32 = bits(&[7, 12, 14]);
const XSAVE: u32 = 1 << 26;
const OSXSAVE: u32 = 1 << 27;
/// FMA, AVX, F16C; in leaf 7 AVX2.
const AVX_ECX: u32 = bits(&[12, 28, 29]);
const AVX2: u32 = 1 << 5;
const CR4_OSXSAVE: u64 = 1 << 18;
const CR4_PKE: u64 = 1 << 22;
/// XCR0: x87, SSE, AVX, the three parts of AVX-512, PKRU, tile configuration and data.
const XCR0_GUEST: u64 = 7 | AVX512 | features::PKRU | TILES;
const TILES: u64 = features::TILE_CONFIG | features::TILE_DATA;
/// Leaf 7, edx, with tiles: AMX-BF16 AMX-TILE AMX-INT8.
const AMX_EDX: u32 = bits(&[22, 24, 25]);
const MSR_XFD: u32 = 0x1C4;
const MSR_XFD_ERR: u32 = 0x1C5;
const AVX512: u64 = 0xE0;
const HYPERVISOR: u32 = 1 << 31;
/// Leaf 7: FSGSBASE BMI1 SMEP BMI2 ERMS RDSEED ADX SMAP CLFLUSHOPT CLWB SHA; UMIP GFNI CLDEMOTE MOVDIRI MOVDIR64B.
const EXTENDED_EBX: u32 = bits(&[0, 3, 7, 8, 9, 18, 19, 20, 23, 24, 29]);
const EXTENDED_ECX: u32 = bits(&[2, 8, 25, 27, 28]);
/// Leaf 7, with AVX: VAES VPCLMULQDQ.
const AVX_EXTENDED_ECX: u32 = bits(&[9, 10]);
/// Leaf 7, with AVX-512: F DQ IFMA PF ER CD BW VL; VBMI VBMI2 VNNI BITALG VPOPCNTDQ; 4VNNIW 4FMAPS VP2INTERSECT
/// FP16.
const AVX512_EBX: u32 = bits(&[16, 17, 21, 26, 27, 28, 30, 31]);
const AVX512_ECX: u32 = bits(&[1, 6, 11, 12, 14]);
const AVX512_EDX: u32 = bits(&[2, 3, 8, 23]);
/// Leaf 0x80000001, edx: the copies of leaf 1, SYSCALL NX MMXEXT FFXSR 1GiB-pages LM. Not: RDTSCP.
const AMD_EDX: u32 = bits(&[0, 1, 2, 3, 4, 5, 6, 8, 9, 11, 13, 15, 16, 17, 20, 22, 23, 24, 25, 26, 29]);
/// ecx: LAHF ABM SSE4A MisAlignSse 3DNowPrefetch. Not: SVM.
const AMD_ECX: u32 = bits(&[0, 5, 6, 7, 8]);

const fn bits(list: &[u8]) -> u32 {
    let mut mask = 0;
    let mut i = 0;
    while i < list.len() {
        mask |= 1 << list[i];
        i += 1;
    }
    mask
}

/// What the guest may put into XCR0 (0: it has no XSAVE).
fn supported() -> u64 {
    let mut host = xsave_mask() & XCR0_GUEST;
    // tiles come with XFD, which lets the guest's system give them to its programs one by one
    if host & TILES != TILES || features::dynamic_mask() == 0 {
        host &= !TILES;
    }
    if host & 3 == 3 { host } else { 0 }
}

/// XCR0 values the processor accepts: x87 stays on, AVX needs SSE, AVX-512 is whole and needs AVX.
fn valid_xcr0(value: u64) -> bool {
    let wide = value & AVX512;
    value & 1 != 0
        && value & !supported() == 0
        && (value & 4 == 0 || value & 2 != 0)
        && (wide == 0 || wide == AVX512 && value & 4 != 0)
        && matches!(value & TILES, 0 | TILES)
}

/// Bytes of an XSAVE area with the components of `xcr0`.
fn area(xcr0: u64) -> u32 {
    features::size_of_mask(xcr0 | 3) as u32
}

fn intel() -> bool {
    __cpuid_count(0, 0).ebx == u32::from_le_bytes(*b"Genu")
}

/// Intel's leaf 4, a cache of the host per subleaf (AMD has zeros there): the guest's cores are cores, not threads of
/// one, each with caches of its own below the third level.
fn cache(a: u32, level_3_shared: u32) -> u32 {
    if a & 0x1F == 0 {
        return a;
    }
    let sharing = if a >> 5 & 7 >= 3 { level_3_shared } else { 0 };
    a & 0x3FF | 1 << 8 | sharing << 14 | level_3_shared << 26
}

/// `xcr0` and `cr4` are the guest's; it is processor `cpu` of `cpus` in one package; `pc`: it started
/// firmware.
#[allow(clippy::too_many_arguments)]
fn cpuid(leaf: u32, sub: u32, xcr0: u64, cr4: u64, cpu: u32, cpus: u32, pc: bool) -> (u32, u32, u32, u32) {
    let platform = if pc { PC_EDX } else { 0 };
    // bits of the APIC id that number the cores
    let core_bits = cpus.next_power_of_two().trailing_zeros();
    let many = cpus > 1;
    let xsave = supported();
    let avx = xsave & 4 != 0;
    let wide = xsave & AVX512 == AVX512;
    let keys = xsave & features::PKRU != 0;
    let tiles = xsave & TILES == TILES;
    let enabled = cr4 & CR4_OSXSAVE != 0;
    // beyond the host's highest leaf (also the hypervisor leaves): zeros
    let (a, b, c, d) = if leaf <= __cpuid_count(leaf & 0x8000_0000, 0).eax {
        let host = __cpuid_count(leaf, sub);
        (host.eax, host.ebx, host.ecx, host.edx)
    } else {
        (0, 0, 0, 0)
    };
    let word = |s: &[u8; 4]| u32::from_le_bytes(*s);
    match leaf {
        0 => (
            a.min(if tiles {
                0x1E
            } else if xsave != 0 {
                0xD
            } else {
                7
            }),
            b,
            c,
            d,
        ),
        // the tile palettes and what the tile instructions multiply
        0x1D | 0x1E if tiles => (a, b, c, d),
        // the APIC id and the count of processors; the CLFLUSH line size stays
        1 => {
            let mut features = c & BASIC_ECX | if pc { 0 } else { HYPERVISOR };
            if xsave != 0 {
                features |= XSAVE | if enabled { OSXSAVE } else { 0 } | if avx { c & AVX_ECX } else { 0 };
            }
            (a, b & 0xFF00 | cpus << 16 | cpu << 24, features, d & (BASIC_EDX | platform) | u32::from(many) << 28)
        }
        4 if intel() => (cache(a, (1 << core_bits) - 1), b, c, d),
        // ARAT: the APIC timer runs while the processor halts
        6 if pc => (1 << 2, 0, 0, 0),
        7 if sub == 0 => {
            let vex = if avx { AVX_EXTENDED_ECX } else { 0 };
            let ebx = EXTENDED_EBX | if avx { AVX2 } else { 0 } | if wide { AVX512_EBX } else { 0 };
            // PKU, and OSPKE as the guest set CR4.PKE; WAITPKG where VT-x lets a guest wait
            let keys = if keys { 1 << 3 | u32::from(cr4 & CR4_PKE != 0) << 4 } else { 0 };
            let wait = if crate::vm::vmx::user_wait() { 1 << 5 } else { 0 };
            let ecx =
                c & (EXTENDED_ECX | vex | if wide { AVX512_ECX } else { 0 } | wait | keys & 1 << 3) | keys & 1 << 4;
            let edx = if wide { AVX512_EDX } else { 0 } | if tiles { AMX_EDX } else { 0 };
            (0, b & ebx, ecx, d & edx)
        }
        // the state components: what XCR0 may hold and the size of the area; XSAVEOPT only (no XSS register)
        0xD if xsave != 0 => match sub {
            0 => (xsave as u32, area(xcr0), area(xsave), 0),
            1 => (a & (1 | u32::from(tiles) << 4), 0, 0, 0),
            // each component lies where the host has it
            2..=18 if xsave >> sub & 1 != 0 => (a, b, c, d),
            _ => (0, 0, 0, 0),
        },
        0x4000_0000 => (0x4000_0000, word(b"Derp"), word(b"OSVM"), word(b"\0\0\0\0")),
        0x8000_0000 => (a.min(0x8000_0008), b, c, d),
        // CmpLegacy: the logical processors of leaf 1 are cores
        0x8000_0001 => (a, b, c & AMD_ECX | u32::from(many) << 1, d & (AMD_EDX | platform)),
        0x8000_0002..=0x8000_0006 => (a, b, c, d), // name and caches
        0x8000_0007 => (0, 0, 0, d & 1 << 8),      // the time stamp counter runs at one rate
        // address widths; the number of cores and the bits of the APIC id that hold theirs
        0x8000_0008 => (a & 0xFFFF, 0, if many { core_bits << 12 | (cpus - 1) } else { 0 }, 0),
        _ => (0, 0, 0, 0),
    }
}

const MSR_APIC_BASE: u32 = 0x1B;
const MSR_MISC_ENABLE: u32 = 0x1A0;
/// Fast string operations are on; there is no branch trace store and no event sampling.
const MISC_ENABLE: u64 = 1 | 1 << 11 | 1 << 12;
const MSR_PAT: u32 = 0x277;
const MSR_EFER: u32 = 0xC000_0080;
/// SCE LME LMA NXE FFXSR; SVME and VMX stay the host's.
const EFER_GUEST: u64 = 1 | 1 << 8 | 1 << 10 | 1 << 11 | 1 << 14;
const EFER_LMA: u64 = 1 << 10;

impl Vcpu {
    pub(super) fn cpuid(&mut self) {
        let (leaf, sub) = (self.control.eax(), self.registers.rcx as u32);
        let cr4 = self.control.cr4();
        let (cpu, cpus) = (self.index as u32, self.shared.bus.count() as u32);
        let (a, b, c, d) = cpuid(leaf, sub, self.control.xcr0(), cr4, cpu, cpus, self.shared.firmware);
        self.control.set_eax(a);
        (self.registers.rbx, self.registers.rcx, self.registers.rdx) = (b.into(), c.into(), d.into());
        self.control.advance(2);
    }

    /// XSETBV: only XCR0, only what the guest is offered.
    pub(super) fn xsetbv(&mut self) {
        if self.control.cr4() & CR4_OSXSAVE == 0 {
            self.control.inject_exception(6, None);
            return;
        }
        let value = u64::from(self.control.eax()) | self.registers.rdx << 32;
        if self.control.cpl() != 0 || self.registers.rcx as u32 != 0 || !valid_xcr0(value) {
            self.control.inject_exception(13, Some(0));
            return;
        }
        self.control.set_xcr0(value);
        self.control.advance(3);
    }

    /// RDMSR or WRMSR. Unknown registers read as zero and ignore writes.
    pub(super) fn msr(&mut self, write: bool) {
        let msr = self.registers.rcx as u32;
        // only a firmware guest is told of these registers
        let pc = self.shared.firmware;
        if !write {
            let mtrr = self.mtrr.read(msr).filter(|_| pc);
            let value = match msr {
                MSR_EFER => self.control.efer(),
                MSR_PAT => self.control.pat(),
                MSR_APIC_BASE => 0xFEE0_0000 | u64::from(self.index == 0) << 8 | u64::from(self.apic.enabled) << 11,
                MSR_XFD => self.control.xfd().0,
                MSR_XFD_ERR => self.control.xfd().1,
                // without bit 0 Linux would not use REP MOVS
                MSR_MISC_ENABLE if intel() => MISC_ENABLE,
                _ => mtrr.unwrap_or(0),
            };
            self.control.set_eax(value as u32);
            self.registers.rdx = value >> 32;
        } else {
            let value = u64::from(self.control.eax()) | self.registers.rdx << 32;
            let valid = match msr {
                MSR_EFER => value & !EFER_GUEST == 0,
                MSR_PAT => value.to_le_bytes().iter().all(|&b| matches!(b, 0 | 1 | 4..=7)),
                // the APIC stays where it is and has no x2APIC mode
                MSR_APIC_BASE => value & !0x900 == 0xFEE0_0000,
                MSR_XFD | MSR_XFD_ERR if supported() & TILES != 0 => value & !features::TILE_DATA == 0,
                _ => !pc || self.mtrr.write(msr, value) != Some(false),
            };
            if !valid {
                self.control.inject_exception(13, Some(0));
                return;
            }
            match msr {
                MSR_EFER => {
                    let kept = self.control.efer() & EFER_LMA;
                    self.control.set_efer(value & !EFER_LMA | kept);
                }
                MSR_PAT => self.control.set_pat(value),
                // only the values the check above let through; without tiles they stay 0
                MSR_XFD if supported() & TILES != 0 => self.control.set_xfd(Some(value), None),
                MSR_XFD_ERR if supported() & TILES != 0 => self.control.set_xfd(None, Some(value)),
                MSR_APIC_BASE => {
                    self.apic.enabled = value & 1 << 11 != 0;
                    self.shared.bus.publish(self.index, &self.apic);
                }
                _ => {}
            }
        }
        self.control.advance(2);
    }
}
