# DerpOS roadmap

Goal: an own x86-64 OS (no Linux code) that runs on real modern PCs, first in
text mode, later with a graphical UI. It can mount Windows and Linux partitions;
its own native filesystem is DerpFS.

Status legend: [x] done and tested in QEMU, [~] in progress, [ ] open.

## 1. Boot and platform
- [x] UEFI boot, EFI app is the kernel (MSVC build, `build.bat`, `run.bat`)
- [x] Framebuffer text console + serial mirror, 8x16 font
- [x] GDT/TSS, IDT, CPU exception reports
- [x] Physical page allocator, kernel heap (64 MiB)
- [~] ACPI tables, LAPIC/IOAPIC, LAPIC timer (HPET/PM-timer calibrated)
- [~] Own page tables, memory above 4 GiB, reclaim boot services memory
- [~] Shadow framebuffer (no VRAM reads)
- [ ] SMP (start the other cores), real-time clock

## 2. Input
- [x] PS/2 keyboard (German layout), serial console input
- [x] USB: xHCI, HID boot keyboard (German layout incl. AltGr), `lsusb`
- [ ] USB hubs, hot plug, key repeat
- [ ] USB mouse / tablet (needed for the GUI)

## 3. Storage
- [x] PCI enumeration (`lspci`)
- [x] AHCI/SATA
- [x] NVMe (polled, 512 B and 4K LBA namespaces, several controllers)
- [x] USB mass storage (Bulk-Only, SCSI, > 2 TiB)
- [~] IDE/PATA, HDD robustness, fast I/O (NCQ, deep NVMe queues, block cache)
- [x] GPT and MBR partitions (`lsblk`)

## 4. Filesystems
- [x] Filesystem driver interface, shell: mount/umount/ls/cd/pwd/cat/write/cp/mkdir/rm/sum
- [x] FAT32 read-write (8.3 names on create, long names read)
- [x] ext4 read-only (extents, block maps, 64bit, meta_bg, htree dirs read linearly) - verified against a real mkfs.ext4 image (e2fsprogs 1.47.4, metadata_csum, 1 KiB blocks): all sizes and byte sums match
- [ ] ext4: follow symlinks, show UTF-8 names beyond German umlauts
- [~] NTFS read-only (Windows partitions)
- [~] DerpFS: native copy-on-write filesystem with checksums
- [ ] Write support for ext4 / NTFS (only after read paths are proven on real images)

## 5. Core OS
- [ ] Scheduler, kernel threads
- [ ] User mode (ring 3), system calls, ELF loader, processes
- [ ] Virtual memory per process
- [ ] File descriptors / VFS with several mounts at once

## 6. GUI
- [ ] Mouse, window manager on the shadow framebuffer, terminal window, file browser
