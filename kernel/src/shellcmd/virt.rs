//! `virt`: what this PC offers for running other systems as guests.

use crate::{acpi, println, vm};
use core::arch::x86_64::__cpuid;

pub fn virt() {
    let yes = |on: bool| if on { "yes" } else { "no" };
    let highest = __cpuid(0x8000_0000).eax;
    let svm = highest >= 0x8000_0001 && __cpuid(0x8000_0001).ecx >> 2 & 1 != 0;
    let nested = svm && highest >= 0x8000_000A && __cpuid(0x8000_000A).edx & 1 != 0;
    let table = |name: &[u8; 4]| acpi::info().is_some_and(|a| a.tables.iter().any(|t| &t.signature == name));
    println!("AMD-V (SVM): {}", yes(svm));
    println!("nested paging: {}", yes(nested));
    println!("Intel VT-x: {}", yes(__cpuid(1).ecx >> 5 & 1 != 0));
    match vm::available() {
        Ok(()) => println!("virtual machines: yes"),
        Err(e) => println!("virtual machines: no ({e})"),
    }
    println!("IOMMU table: AMD (IVRS) {}, Intel (DMAR) {}", yes(table(b"IVRS")), yes(table(b"DMAR")));
}
