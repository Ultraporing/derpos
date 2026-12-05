//! DerpOS: the UEFI application is the kernel.

#![no_std]
#![no_main]
#![allow(dead_code)] // interfaces for drivers that are still being ported

extern crate alloc;

mod ahci;
mod block;
mod console;
mod cpu;
mod crc32c;
mod crypto;
mod derpfs;
mod dma;
mod efi;
mod exfat;
mod ext4;
mod fat32;
mod files;
mod fs;
mod gui;
mod keyboard;
mod mem;
mod ntfs;
mod nvme;
mod part;
mod pci;
mod serial;
mod shell;
mod sync;
mod text;
mod usb;

use core::ptr::null_mut;

static mut MEMORY_MAP: [u64; 8192] = [0; 8192];

#[unsafe(export_name = "efi_main")]
extern "efiapi" fn main(image: efi::Handle, system: &'static efi::SystemTable) -> efi::Status {
    let boot = unsafe { &*system.boot };

    let mut gop: *mut core::ffi::c_void = null_mut();
    let status = (boot.locate_protocol)(&efi::GOP_GUID, core::ptr::null(), &mut gop);
    if efi::is_error(status) {
        return status;
    }
    let mode = unsafe { &*(*(gop as *const efi::Gop)).mode };
    let info = unsafe { &*mode.info };
    if info.pixel_format > 1 {
        return 1 << 63 | 3; // unsupported
    }

    // TSC frequency, while the firmware can still time for us.
    let start = cpu::rdtsc();
    (boot.stall)(100_000);
    let tsc_per_second = (cpu::rdtsc() - start) * 10;

    let map = &raw mut MEMORY_MAP as *mut u8;
    let (mut size, mut key, mut descriptor_size, mut version);
    (key, descriptor_size, version) = (0, 0, 0);
    let mut attempts = 0;
    loop {
        size = size_of::<[u64; 8192]>();
        let status = (boot.get_memory_map)(&mut size, map, &mut key, &mut descriptor_size, &mut version);
        if efi::is_error(status) {
            return status;
        }
        let status = (boot.exit_boot_services)(image, key);
        if !efi::is_error(status) {
            break;
        }
        attempts += 1;
        if attempts > 3 {
            return status;
        }
    }

    // From here on the machine is ours.
    cpu::cli();
    serial::init();
    console::init(mode.fb_base as *mut u32, info.width as usize, info.height as usize, info.stride as usize, info.pixel_format == 1);
    cpu::init(tsc_per_second);
    mem::init(unsafe { core::slice::from_raw_parts(map, size) }, descriptor_size);
    console::enable_shadow();
    cpu::sti();
    ahci::init();
    nvme::init();
    usb::init();

    console::set_color(console::WHITE, console::BLUE);
    println!(" DerpOS 0.3 (x86-64, UEFI, Rust) ");
    console::set_color(console::LIGHT_GREY, console::BLACK);
    println!("Framebuffer {}x{}, {} MiB heap. Type 'help'.\n", info.width, info.height, mem::stats().1 >> 20);

    shell::run(unsafe { &*system.runtime })
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    cpu::cli();
    console::CONSOLE.force_unlock();
    console::set_color(console::WHITE, console::RED);
    println!("\nkernel panic: {info}");
    cpu::halt_forever()
}
