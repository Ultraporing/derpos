# DerpOS roadmap

## Vision
An own x86-64 operating system (no Linux code), written in Rust, for real modern
PCs. Text mode first, graphical UI later. It has its own filesystem (DerpFS),
can use Windows and Linux partitions, and is meant to become an interop layer to
the other operating systems installed on the same PC: running their programs
with their own installations, kernels and drivers, as close to native as possible.

## Port to Rust (`kernel/`, build with `kernel\build.bat`)
The C kernel in `src/` (tag `c-reference`) is the reference until the Rust kernel
reaches parity. Test both with `python -I tools/regress.py <build dir> <work dir> [image]`.
Shell commands and output formats stay identical.

| Part | C reference | Rust |
|---|---|---|
| UEFI boot, console, serial, shell | done | done |
| GDT/IDT, exceptions, APIC timer, heap | done | done |
| PS/2 keyboard | done | done (polled) |
| Own page tables and stack, all RAM, firmware memory reclaimed | partly verified | done (QEMU, up to 16 GiB) |
| ACPI (tables, CPUs, power off, reset) | partly verified | done (QEMU) |
| IOAPIC (device interrupts) | partly verified | open (devices are polled) |
| All CPU cores, kernel threads | none | done (QEMU, up to 8 CPUs) |
| Block cache | unfinished | open |
| PCI, AHCI, NVMe | done / tuning unfinished | done (no block cache; 4 KiB-sector disks show no partitions) |
| USB keyboard and storage (no hubs, hot plug, key repeat) | done | done |
| GPT/MBR, FAT32 | done | done |
| ext4 (read), NTFS (read) | done, checked against Linux-made images | done, checked against the same images; NTFS also with a Windows-written stick |
| ext4 write | none | done without journaling, checked with `e2fsck`; including hashed directories |
| DerpFS | smoke-tested | done, checked with `tools/mkderpfs.py` |
| exFAT | unfinished (`wip/exfat.c`) | done (read/write, checked with Linux; Windows reads the result and its drive scan finds no errors) |
| Checksums, cryptography, compression | not started | CRC32/32C, SHA-2, HMAC, inflate, LZ4; no ciphers yet |

## After parity
1. Scheduler, threads, user mode, system calls, ELF loader, VFS with several mounts
2. GUI: first version done (mouse, windows, terminal, file browser, text viewer);
   open: resizing, several terminals, scrolling, file operations in the browser

## Interop with installed operating systems
- **Hypervisor route (main path):** DerpOS boots the installed Windows or Linux
  from its own partition as a guest (AMD-V/SVM or VT-x, nested paging, IOMMU
  pass-through for GPU and USB) and later shows its programs in DerpOS windows.
  Their kernels and drivers run unmodified.
- **Per-program route:** a Linux system call layer that runs programs from an
  installed distribution. Doing the same for Windows programs is far harder.
- **macOS:** its licence allows it only on Apple hardware; reading APFS is possible.

### Notes from testing on Windows
- Windows Defender "Controlled folder access" blocks raw disk writes by other
  programs. A future Windows-side installer for DerpOS must expect that.
- Real PCs often have Secure Boot on: DerpOS needs a signed boot path before it
  can be started there without changing firmware settings.

### Data safety rules
- A partition is either mounted by DerpOS or owned by a running guest, never both.
- No writes to NTFS while Windows is hibernated or Fast Startup is active.
- Booting Windows through DerpOS changes TPM measurements: with BitLocker, have
  the recovery key before any experiment.
- Foreign filesystems stay read-only until proven on real images.

## Requested next (2026-12-05)

- Boot with Secure Boot enabled (signed boot path; test in QEMU with a Secure Boot
  firmware before touching real machines).
- ARM64 builds in addition to x86-64. This is a port of its own (interrupts, paging,
  CPU startup). 32-bit x86 and 32-bit ARM are not planned.
- Remove the C kernel once the port is complete (block cache is the open item).
