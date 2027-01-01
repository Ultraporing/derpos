//! DerpOS: the UEFI application is the kernel.

#![no_std]
#![no_main]
#![allow(dead_code)] // interfaces for drivers that are still being ported

extern crate alloc;

mod acpi;
mod ahci;
mod apfs;
mod arith;
mod art;
mod autostart;
mod batch;
mod bench;
mod bitlocker;
mod block;
mod btrfs;
mod cache;
mod clipboard;
mod clock;
mod console;
mod cpu;
mod crc32c;
mod crypto;
mod derpfs;
mod display;
mod dma;
mod efi;
mod exfat;
mod ext4;
mod fat16;
mod fat32;
mod files;
mod firmware;
mod fs;
mod gui;
mod hda;
mod hfsplus;
mod higher;
mod highlight;
mod hw;
mod i18n;
mod input;
mod irq;
mod iso9660;
mod keyboard;
mod keymap;
mod limits;
mod location;
mod luks;
#[cfg(feature = "linux-drivers")]
mod lx;
mod mem;
mod net;
mod ntfs;
mod nvme;
mod paging;
mod part;
mod pci;
mod phys;
mod pipe;
mod power;
mod process;
mod procfs;
mod registry;
mod resolution;
mod rng;
mod schedbench;
mod screen;
mod script;
mod secureboot;
mod serial;
mod session;
mod settings;
mod shell;
mod shellcmd;
mod sleepcheck;
mod smp;
mod splash;
mod sync;
mod task;
mod testlog;
mod text;
mod tls;
mod usb;
mod usercopy;
mod vars;
mod virtio;
mod vm;
mod web;
mod xfs;

use core::ptr::null_mut;

static mut MEMORY_MAP: [u64; 8192] = [0; 8192];

const STACK_SIZE: usize = 512 * 1024;

/// What the kernel needs after leaving the firmware's stack.
struct Boot {
    runtime: &'static efi::RuntimeServices,
    map: &'static [u8],
    descriptor_size: usize,
    width: u32,
    height: u32,
    low_page: Option<u64>, // for starting the other CPUs
}

#[unsafe(export_name = "efi_main")]
extern "efiapi" fn main(image: efi::Handle, system: &'static efi::SystemTable) -> efi::Status {
    let boot = unsafe { &*system.boot };

    let mut gop: *mut core::ffi::c_void = null_mut();
    let status = (boot.locate_protocol)(&efi::GOP_GUID, core::ptr::null(), &mut gop);
    if efi::is_error(status) {
        return status;
    }
    resolution::at_boot(boot, image, gop as *mut efi::Gop);
    let mode = unsafe { &*(*(gop as *const efi::Gop)).mode };
    let info = unsafe { &*mode.info };
    // a picture only through the firmware's calls (virtio-gpu-pci in QEMU): no framebuffer until a display driver
    // brings one, the serial port until then
    let linear = info.pixel_format <= 1;
    let (fb_base, fb_size) = if linear { (mode.fb_base, mode.fb_size as u64) } else { (0, 0) };

    efi::find_boot_partition(boot, image);
    let image_base = efi::image_base(boot, image).unwrap_or(0);

    // TSC frequency, while the firmware can still time for us.
    let start = cpu::rdtsc();
    (boot.stall)(100_000);
    let tsc_per_second = (cpu::rdtsc() - start) * 10;

    let rsdp = acpi::find_rsdp(system);
    secureboot::read(unsafe { &*system.runtime });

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
    let handover = Handover {
        runtime: unsafe { &*system.runtime },
        map_size: size,
        descriptor_size,
        width: info.width,
        height: info.height,
        stride: info.stride,
        rgb: info.pixel_format != 0,
        linear,
        fb_base,
        fb_size,
        image_base,
        tsc_per_second,
        rsdp,
    };
    // SAFETY: interrupts are off, only this CPU runs, and the image lies where the firmware says
    unsafe { higher::enter(image_base, machine, &raw const handover as u64) }
}

/// What the higher half needs from the code that left the firmware; lies on the firmware's stack.
struct Handover {
    runtime: &'static efi::RuntimeServices,
    map_size: usize,
    descriptor_size: usize,
    width: u32,
    height: u32,
    stride: u32,
    rgb: bool,
    linear: bool,
    fb_base: u64,
    fb_size: u64,
    image_base: u64,
    tsc_per_second: u64,
    rsdp: [u64; 2],
}

/// The first code of the kernel at its address in the upper half: processor, memory, then an own stack.
extern "win64" fn machine(handover: u64) -> ! {
    // SAFETY: `efi_main` passed its `Handover`, on a stack that is still mapped
    let h = unsafe { &*(handover as *const Handover) };
    let (linear, fb_base, fb_size, descriptor_size) = (h.linear, h.fb_base, h.fb_size, h.descriptor_size);
    serial::init();
    let shown = |n: u32| if linear { n as usize } else { 0 };
    console::init(fb_base as *mut u32, shown(h.width), shown(h.height), shown(h.stride), h.rgb);
    // where the code is, for `derptool debug` (the debugger's slide)
    println!("Image base: {:#x}", higher::WINDOW + h.image_base);
    cpu::init(h.tsc_per_second);
    println!("Vector units: {}", cpu::vector_text());
    let memory = unsafe { core::slice::from_raw_parts(&raw const MEMORY_MAP as *const u8, h.map_size) };
    mem::init(memory, descriptor_size);
    paging::init(memory, descriptor_size, fb_base, fb_size);
    mem::rebase();
    if linear {
        console::firmware_moved(phys::ptr(fb_base));
    }
    cpu::move_to_alias();
    // only now: the firmware's tables may mark the kernel's memory as the user's
    cpu::guard_user_memory();
    // Copies what it needs before boot services memory is reclaimed.
    acpi::init(h.rsdp, memory, descriptor_size);

    // Move to an own stack; the firmware's lies in memory that gets reclaimed.
    let boot_info = Boot {
        runtime: h.runtime,
        map: memory,
        descriptor_size,
        width: h.width,
        height: h.height,
        low_page: smp::find_low_page(memory, descriptor_size),
    };
    let stack = alloc::vec![0u128; STACK_SIZE / 16].leak();
    let top = stack.as_mut_ptr_range().end;
    let boot_info = alloc::boxed::Box::leak(alloc::boxed::Box::new(boot_info));
    unsafe {
        core::arch::asm!(
            "mov rsp, {top}",
            "sub rsp, 32",
            "call {run}",
            top = in(reg) top,
            run = sym run,
            in("rcx") boot_info as *const Boot,
            options(noreturn),
        )
    }
}

extern "win64" fn run(boot: &'static Boot) -> ! {
    // on a stack of the kernel now: nothing points into the identity map any more
    paging::drop_identity();
    mem::reclaim_boot_services(boot.map, boot.descriptor_size);
    console::enable_shadow();
    let boot_screen = splash::show();
    task::init();
    cpu::sti();
    smp::init(boot.low_page);
    power::init();
    ahci::init();
    nvme::init();
    net::init();
    hda::init();
    usb::init();
    net::init_late();
    input::init();
    display::init();

    splash::done(boot_screen);
    console::set_color(console::WHITE, console::BLUE);
    println!(" DerpOS 0.23 (x86-64, UEFI, Rust) ");
    console::set_color(console::LIGHT_GREY, console::BLACK);
    println!(
        "Framebuffer {}x{}, {} MiB heap, {} CPU(s). Type 'help'.",
        boot.width,
        boot.height,
        mem::stats().1 >> 20,
        task::cpus().len()
    );
    println!("Secure Boot: {}\n", secureboot::state());
    if cfg!(feature = "readonly") {
        println!("Test build: disks and the hardware clock are not written.\n");
    }

    shell::run(boot.runtime)
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    cpu::cli();
    cpu::stop_other_cpus();
    console::CONSOLE.force_unlock();
    console::set_color(console::WHITE, console::RED);
    println!("\nkernel panic: {info}");
    display::panic_flush();
    cpu::halt_forever()
}
