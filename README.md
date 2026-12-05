# DerpOS

A small x86-64 hobby kernel that boots directly via UEFI. It started as an
experiment with https://littleosbook.github.io; that 32-bit GRUB/Bochs version
is kept in `legacy/`.

## Requirements (Windows)
- Visual Studio or Build Tools with the C++ x64 tools (`cl`, `ml64`, `link`)
- QEMU with the bundled EDK2 firmware (default `F:\qemu`, override with `QEMU_DIR`)

## Build and run
    build.bat
    run.bat

## Features
- UEFI boot, the EFI application is the kernel
- Framebuffer text console (8x16 font), mirrored to COM1
- Own GDT/TSS and IDT with exception reports
- PIT timer and PS/2 keyboard (German layout) via the legacy PIC
- Physical page allocator and a 4 MiB kernel heap
- Shell (keyboard or serial): `help`, `clear`, `echo`, `mem`, `memtest`, `uptime`,
  `int3`, `crash`, `reboot`, `shutdown`

## Limitations
No own page tables yet (the firmware's identity mapping stays), no APIC, no
userspace or multitasking, no disk or file system. PS/2 only, no USB driver.
Secure Boot must be off.

## Font
`src/font.h` is extracted from SeaVGABIOS (LGPL) with `tools/mkfont.py`.
