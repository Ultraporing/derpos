# DerpOS roadmap

## Vision
An own x86-64 operating system (the kernel contains no Linux code), written in Rust, for real modern
PCs. Text mode first, graphical UI later. It has its own filesystem (DerpFS),
can use Windows and Linux partitions, and is meant to become an interop layer to
the other operating systems installed on the same PC: running their programs
with their own installations, kernels and drivers, as close to native as possible.

## Status
The port from C to Rust is complete; the C kernel is kept under the tag `c-reference`.
Test with `derptool regress <build dir> <work dir> [image]`.
`derptool pescan <folder>` lists, without changing anything, what keeps the Windows programs in a folder from running.

| Part | State (tested in QEMU) |
|---|---|
| UEFI boot, console, serial, shell, exceptions, timer | done |
| Secure Boot (own key, or shim with MOK) | works in QEMU; open on real PCs |
| Own page tables and stack, heap over all RAM | done (tested up to 48 GiB) |
| ACPI (tables, CPUs, power off, reset) | done |
| Display | firmware framebuffer (changed spans only, write-combining); virtio-gpu 2D with mode change at run time (QEMU only), also by Linux's DRM driver (`display linux`, #321); open: real GPUs, vsync (#37) |
| Sound (Intel HDA, WAV playback) | QEMU's codec only; no recording, no mixing, no real codecs tested |
| Network (e1000, ARP, IPv4, ICMP, UDP, TCP, DHCP, DNS, http) | 8 connections, stop and wait; https (TLS 1.3 only, no resumption); e1000 and virtio-net (QEMU only, no real cards yet) |
| Linux drivers (optional feature, [docs/linux-drivers.md](docs/linux-drivers.md)) | 33 wired network drivers of Linux 6.18 built in, nine of them for USB adapters; eight PCI ones pass DHCP and ping in QEMU, most of the rest have no emulated card and are untested; next: hot plug for USB adapters, WLAN, building drivers on the machine |
| User mode, system calls, ELF loader | static PIE and fixed address (non-PIE, 2 MiB to 1 GiB) programs, about 70 Linux system calls; a Rust std + musl program and Alpine's static busybox run with threads (clone, futex) lists directories; fork, execve (between 64 and 32 bit too), wait4; pipes, dup2, signals also for CPU faults, with SA_RESTART, rt_sigsuspend and SIGCHLD (sigaltstack per process, no job control); static i386 programs, also with a C library (musl), run in compatibility mode (#33; files, time, directory calls, threads, fork, execve and signals work); 16-bit Windows (NE) programs: segments in an LDT, start-up code, DOS file calls, memory API, windows with a message loop, controls, menus, modal dialogs, string resources and wsprintf (#95, #239) |
| All CPU cores, kernel threads | done (up to 64 CPUs, tested with 16) |
| IOAPIC / MSI device interrupts | done: MSI/MSI-X for NVMe, AHCI, xHCI, HDA, virtio-net; IOAPIC (MADT overrides) for PS/2 and COM1; e1000 still polled (no MSI, INTx needs _PRT) |
| Device interrupts | done for all built-in devices except the e1000 (tick polled) and the virtio-gpu control queue (answers within microseconds); `irq` counts per source; a slow look stays as fallback |
| PS/2 and USB keyboard and mouse | done, as events with hooks and per-target queues (docs/input.md); hubs and hot plug on root ports done; event devices for Linux programs and Windows console input records done (#25) |
| PCI, AHCI, NVMe, USB storage, block cache | done; 4 KiB-sector disks through a 512-byte view (QEMU only) |
| GPT/MBR, FAT32, DerpFS | done |
| exFAT | read/write, checked with Linux and Windows |
| ext4 | read/write, journaled (jbd2, ordered mode) and replayed on `mount -w`, checked with `e2fsck` (also many block groups, full disk, no free inodes, hard links; bigalloc is refused) |
| NTFS | read; overwrite, create and delete files and folders, growing allowed. directories grow and shrink (index blocks are split and merged), the MFT grows. CI checks the result with chkdsk and a B+tree checker. Changes are not journaled (dirty flag and write order for chkdsk) |
| APFS, ReFS | APFS read only (no encrypted, sealed or compressed data, no snapshots); ReFS recognized and named only, there is no public on-disk specification (XFS, btrfs and HFS+ are supported for reading, XFS version 5 and HFS+ without a journal also for writing, btrfs read/write: subvolume changes (create, snapshot, delete) are open) |
| Checksums, hashes, compression | CRC32/32C, SHA-2, HMAC, inflate, LZ4, AES-XTS, BLAKE2b, Argon2; AES-CCM; LUKS1, LUKS2 and BitLocker (XTS, CBC, Elephant; password, recovery password, startup key file, clear key) read and write, unlock from the shell or the explorer |
| Clock, time zones, settings | done in the kernel and shell: RTC read/write (UTC or local), 80 zones with daylight saving rules (compact table, not the full tz database), SNTP client (manual `ntp sync`), locale and format settings, 19 keyboard layouts; Settings app in the desktop done (API in `docs/settings-api.md`); open: automatic time at boot, a time server list and background sync in the settings API, localized day and month names |
| DerpScript | done: `.ds` files, variables, arrays, functions, conditions, loops, traps, here-documents, background programs, exit codes, step limit (`docs/derpscript.md`); open: structured (object) pipeline |

## Next
1. More system calls (files, memory), kernel moved to the high half (#15; image, heap and stacks are there, the
   identity map is left only for firmware calls, Linux driver modules and processor start, SMAP is on; open: the
   higher-half kernel on real hardware, #234) so that ordinary
   Linux binaries fit, VFS with several mounts, dynamic loading
2. GUI: first version done (mouse, windows, terminal, file browser with places sidebar and mounting, text editor, start menu, power menu, clock);
   open: .ds scripts in the explorer, built-in commands still one at a time for all terminals (programs run per terminal, side by side)

## Interop with installed operating systems
- **Hypervisor route (main path):** DerpOS boots the installed Windows or Linux
  from its own partition as a guest (AMD-V/SVM or VT-x, nested paging, IOMMU
  pass-through for GPU and USB) and later shows its programs in DerpOS windows.
  Their kernels and drivers run unmodified.
  Done: `guest` boots a Linux kernel or an installed Linux from its volume, with serial console and copy-on-write virtio disks (docs/guest.md); screen, keyboard, mouse and network for the guest (`-g`, `-n`); UEFI firmware (`-f`, OVMF, serial console) with an AHCI controller, whole disks given read-only, and a screen for it (`-g`); up to 8 processors (`-p`); next:
  an installed Windows as the guest (Windows PE reaches the setup screen). The guests run on AMD-V and on Intel VT-x
  (tested in Bochs; next: real Intel hardware).
- **DOS programs:** `dos` runs console `.COM`/`.EXE` programs in an AMD-V or VT-x real mode guest (docs/dos.md); next: timer and keyboard interrupts, VGA mode 13h, mouse, protected mode for DOS extenders.
- **Per-program route:** a Linux system call layer that runs programs from an
  installed distribution. Windows programs: 64-bit PE executables run (Rust std and the
  MSVC runtime, threads, DLLs from files (beside the program first, as on Windows), file search and file operations, events, semaphores, mutexes and waits, memory, time and locale functions, child processes and pipes (same results as on Windows, checked against it), registry hives (writes kept in memory), snapshots, job objects, fibers, runtimes from WinSxS, and windows on the desktop with
  a small user32/GDI subset); not yet the installed Windows' own system DLLs and drivers. Linux programs have windows on
  the desktop through a Wayland compositor in the kernel, with menus, drag and drop and one clipboard for all programs
  (docs/linux-programs.md); next: X11, OpenGL windows of the virtio-gpu driver (#313).
- **macOS:** its licence allows it only on Apple hardware; APFS volumes can be read.

### Notes from testing on Windows
- Windows Defender "Controlled folder access" blocks raw disk writes by other
  programs. A future Windows-side installer for DerpOS must expect that.
- Real PCs often have Secure Boot on: DerpOS has a signed boot path
  ([docs/secureboot.md](docs/secureboot.md)); it still needs a key enrolled on the PC.

### Data safety rules
- A partition is either mounted by DerpOS or owned by a running guest, never both.
- No writes to NTFS while Windows is hibernated or Fast Startup is active.
- Booting Windows through DerpOS changes TPM measurements: with BitLocker, have
  the recovery key before any experiment.
- Foreign filesystems stay read-only until proven on real images.

## Requested next (2026-12-05)

- Boot with Secure Boot enabled: done in QEMU; trying a real machine is open.
- ARM64 builds in addition to x86-64. This is a port of its own (interrupts, paging,
  CPU startup). 32-bit x86 and 32-bit ARM are not planned.


## Versions and milestones (by priority)

The GitHub milestones are the versions; a release is made when a milestone is done. Order follows the priorities:
speed, input, graphics, 16/32-bit compatibility first, then security and hardware.

| Version | Theme | Issues |
|---|---|---|
| 0.16 | DOS games and old media | released as v0.16.0: #31 DOS programs and games, #46 floppy and CD-ROM drives, #30 Doom, #48 audio streaming, #49 DOS sound (speaker, OPL2, Sound Blaster), #50 DPMI host |
| 0.17 | Speed, input and graphics | released as v0.17.0: #40 scheduler, #51 top, #25 event device, #37 graphics, #36 I/O stack |
| 0.18 | Security and encryption | released as v0.18.0: #5 ciphers and volumes, #7 Secure Boot on a real PC, #44 duress password, #70 scrub freed DerpFS blocks for the duress wipe |
| 0.19 | Programs and desktop | released as v0.19.0: Windows programs (#79, #80, #81, #82, #90, #91), installed systems detected (#74), #17, #73; desktop and settings: #42 display, #58 context menu, #59 editor save, #60 text mode editor, #52 task manager, #53 autostart scripts, #54 virtual consoles, #55 tmux, #61 boot partition, #62 system on DerpFS, #64 named volumes, #63 scrollbars, #56 syntax highlighting, #57 tab completion, #38, #32, #29, #24, #23, #22 |
| 0.20 | Real hardware and drivers | released as v0.20.1: #9 interrupts, #10 USB, Linux network drivers through the translation layer (#39), I225/I226 (#78) and USB Ethernet drivers, #67 faster reads and USB UAS, #93 display resolution. Tested in QEMU; hardware tests and what needs them are in the milestone "Hardware tests" (#8, #11, #12, #39, #66, #72, #78, #94, #153), which blocks no release |
| 0.21 | Programs and 32-bit compatibility | released as v0.21.0: 32-bit Linux programs (#33), Windows programs with sound, menus and installed Windows DLLs (#34, #77, #96), first 16-bit Windows programs (#95), DOS follow-ups (#65), #83 to #89, #92, #14, #16, #18, #43 scripting, #68; #15 kernel in the high half (identity map stays). Tested in QEMU. |
| 0.22 | Interop with installed systems | released as v0.22.0: #26 guest (Linux and Windows PE), #27, #28 programs of installed systems, #41, #238. Tested in QEMU. |
| 0.23 | Filesystems | released: #35, #21, #20, #19, #122, #71 installer migration to DSystem |
| 0.24 | Desktop and program follow-ups | #69 leftovers of the 0.22 desktop issues, #97; rest of the 0.21 issues: #234, #235, #236, #237, #239, #240; rest of 0.22: #253, #254; rest of 0.23: #271 |
| 1.0 | Remote and platforms | #47 headless server and viewers, #13 ARM64 |
