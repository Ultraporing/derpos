//! `isa`: what Windows tells about the processor, and the FS base (free in 64 bit Windows programs) written by the
//! program itself, kept across task switches.

use std::arch::asm;
use std::arch::x86_64::{__cpuid, __cpuid_count};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn IsProcessorFeaturePresent(feature: u32) -> i32;
    fn GetEnabledXStateFeatures() -> u64;
    fn GetThreadEnabledXStateFeatures() -> u64;
    fn EnableProcessOptionalXStateFeatures(features: u64) -> i32;
}

const PF_SSE2: u32 = 10;
const PF_XSAVE: u32 = 17;
const PF_FSGSBASE: u32 = 22;
const PF_AVX: u32 = 39;
const TILE_DATA: u64 = 1 << 18;

fn present(feature: u32) -> bool {
    // SAFETY: no pointers
    unsafe { IsProcessorFeaturePresent(feature) != 0 }
}

fn keeps_fs(thread: u64) -> bool {
    let mine = 0x4321_0000_0000 + thread * 0x100;
    // SAFETY: only called with FSGSBASE; a 64 bit program does not use FS
    unsafe { asm!("wrfsbase {}", in(reg) mine) }
    (0..50).all(|_| {
        std::thread::sleep(std::time::Duration::from_millis(2));
        let now: u64;
        // SAFETY: as above
        unsafe { asm!("rdfsbase {}", out(reg) now) }
        now == mine
    })
}

pub fn run() {
    let (basic, extended) = (__cpuid(1), __cpuid_count(7, 0));
    let (xsave, avx) = (basic.ecx >> 26 & 1 != 0, basic.ecx >> 28 & 1 != 0);
    let fsgsbase = extended.ebx & 1 != 0;
    let told = present(PF_SSE2) && present(PF_XSAVE) == xsave && present(PF_AVX) == avx;
    println!("isa: features told {}", told && present(PF_FSGSBASE) == fsgsbase);
    // SAFETY: no pointers
    let (enabled, thread) = unsafe { (GetEnabledXStateFeatures(), GetThreadEnabledXStateFeatures()) };
    println!("isa: xstate features {}", enabled & 3 == 3 && thread == enabled & !TILE_DATA);
    // SAFETY: as above
    let asked = unsafe { EnableProcessOptionalXStateFeatures(enabled) != 0 };
    let granted = unsafe { GetThreadEnabledXStateFeatures() };
    println!("isa: optional features {}", asked && granted == enabled);
    if fsgsbase {
        let workers: Vec<_> = (1..=4).map(|n| std::thread::spawn(move || keeps_fs(n))).collect();
        let kept = workers.into_iter().all(|w| w.join().unwrap_or(false));
        println!("isa: fs base per thread {kept}");
    }
    crate::context::run();
    crate::stopped::run();
}
