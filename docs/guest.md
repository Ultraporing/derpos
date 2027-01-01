# Linux in a virtual machine (`guest`)

`guest [-m MiB] [-p processors] [-t seconds] [-c "kernel arguments"] [-d disk|volume|image]... [-g | -G WxH] [-n] [-o system | <bzImage> [initrd]]`
boots a
64-bit Linux under AMD-V (SVM) with nested paging or Intel VT-x with EPT and unrestricted guest (#26, design in #41,
#287): a serial console in RAM and virtio disks that
are never written (under UEFI firmware: SATA disks). There is no device of the host in the guest; screen and network only when asked for.

    guest                                      # the installed Linux, found by itself
    guest -o d1p2                              # another one, by volume or name (`lsos`)
    mount d1p1
    guest -d d0p3 -c "rdinit=/bin/sh" vmlinuz-virt initramfs-virt

## Processors

Without `-p` the guest has one processor; `-p 4` gives it four (at most 8; Windows 11 asks for two). Each runs on a
thread of its own, which the scheduler spreads over the cores of the machine, so the guest may have more processors
than the machine has cores. The first one starts the others as on a PC, with INIT and start-up messages of its local
APIC; they talk through the same APIC (interrupts to one, several or all of them, NMI). Interrupts are handed over in
atomic mailboxes (`lapics.rs`), and a processor's own APIC and timer need no lock. The small devices share one lock
that is held for a few instructions, the PCI devices with their disks another one. The first processor serves disks,
network, keyboard and screen. The guest ends when one processor resets or powers off the machine, or when all of them
have halted with interrupts off. Under firmware (`-f`) a reboot (keyboard controller or port 0xCF9) does not end it:
the machine is reset and the firmware starts again (`vm/guest/reboot.rs`).

## Screen, keyboard and mouse

`-g` (1024x768) or `-G WxH` (320x200 to 1920x1200), only on the desktop, gives the guest a frame buffer and shows it
in a window. Linux uses it as its console and as `/dev/fb0` (`simpledrm`); the serial console stays in the terminal.
With `-f` the firmware sets
up the picture instead (see below). The keys and the mouse of the window go to the guest's PS/2 keyboard and mouse; a click keeps the pointer inside until
the start menu key. Closing the window or Ctrl+] in it stops the guest.

## Network

`-n` gives the guest a virtio network card (it needs the right to use the network). The guest is alone on a network of
its own, 192.168.77.0/24, with DerpOS as router: it gets its address and the host's name server by DHCP, and its TCP,
UDP and ping packets go out from the host's address on ports 40000 to 40255. Only answers from the address and port it
sent to come back; it cannot reach the host itself, its link, or multicast and broadcast. Other machines of the local
network can be reached. Fragments and other protocols are dropped, as is IPv6.

## A distribution to try

    derptool guestroot alpine.img      # installs Alpine Linux into a new image, with the network (needs linuxvm)

Written to a disk or attached to a virtual machine, `guest -g -n` finds and boots it; root has no password.

## The installed system

Without a kernel file, `guest` takes the first Linux that `lsos` finds:

- Its disks are the volume of its root (`/dev/vda`) and the volumes its `fstab` lists (`vdb`, ...), at most 6. Each
  is a whole disk without a partition table, so `UUID=` and `LABEL=` entries work, `PARTUUID=` ones do not.
- The kernel is the newest `vmlinuz*` with its initial RAM disk, from the volume of `/boot`, `/boot` of the root or
  the EFI system partition. Rescue kernels are left alone.
- The arguments are `root=/dev/vda rw`, and `rootflags=subvol=` if `fstab` names a btrfs subvolume for `/`. The boot
  loader's configuration is not read.
- The initial RAM disk has to hold the `virtio_pci` and `virtio_blk` drivers (or the kernel has them built in). A RAM
  disk made for one machine only (dracut "hostonly", `MODULES=dep`) may lack them.

A volume belongs to the guest while it runs: it must not be mounted in DerpOS, on any console, and cannot be mounted
until the guest ends.

## Disks

The guest's writes go to memory (4 KiB pieces) and are gone when it ends; the backing volume or image file has no
write path at all. Changes may take half of the memory that is left besides the guest's, at most 1 GiB; after that,
writes fail with an I/O error. `-d` adds a disk: a whole disk (`d1`), a volume (`d1p2`, both from `lsblk`) or an image file. A whole disk is shown
with its partition table, so that an installed system finds its EFI system partition; its volumes may be mounted
read-only meanwhile, not with `-w` (and cannot be until the guest ends). Disks with 4096-byte sectors are refused.

- Keys go to the guest (also Ctrl+C); **Ctrl+]** stops it, as does `-t` after that many seconds.
- Without `-m` the guest gets half of the free memory, 128 MiB to 2 GiB.
- Kernel files given by path are read from any mounted volume. Command line: `console=ttyS0 reboot=k panic=-1
  pci=off tsc=reliable no_timer_check tsc_early_khz=<host rate>` (`pci=conf1` with disks), then the arguments of the installed system
  and the `-c` text.
- `reboot -f` in a directly started guest ends it (keyboard controller reset), as there is no firmware to start again;
  so do `poweroff` (ACPI) and a triple fault, with firmware too.
- Control sequences of the guest are removed from its output; a backspace erases only what the guest printed on the
  current line.

## What the guest sees

| Part | How |
| --- | --- |
| Memory | one zeroed block, mapped with 2 MiB nested (EPT) pages at guest address 0; at most 3 GiB |
| Processors | 1 to 8 (`-p`), 64-bit; the first starts by the 64-bit Linux boot protocol (`vm/guest/boot.rs`) or at the reset vector, the others by INIT and start-up messages (`vm/guest/vcpu.rs`) |
| CPUID | an allow list ([cpu-features.md](cpu-features.md) names the extensions): no AMD-V or VT-x, x2APIC, MONITOR, RDTSCP, performance counters, speculation controls; MTRR, MCE and MCA (no banks) only under firmware; on Intel leaf 4 names the processors as cores |
| MSRs | those swapped by VMLOAD/VMSAVE pass; EFER, PAT, the APIC base and, under firmware, the MTRRs are checked; on Intel `IA32_MISC_ENABLE` says fast strings; the rest reads 0, writes are ignored |
| ACPI | tables at 0xE0000 (RSDP, XSDT, FADT, MADT, a DSDT with the processors, the PCI interrupt routing and S5), PM timer (`vm/guest/acpi.rs`) |
| Interrupts | two 8259A, a local APIC (xAPIC) per processor with inter-processor interrupts and NMI, and an I/O APIC (`vm/guest/pic.rs`, `apic.rs`, `lapics.rs`, `ioapic.rs`, `irq.rs`) |
| Device registers in memory | the `MOV` forms that reach them are decoded and carried out (`vm/guest/insn.rs`, `mmio.rs`) |
| Timer | 8254 (`vm/guest/pit.rs`), the APIC timer, the ACPI PM timer and the time stamp counter |
| Disks | legacy virtio block devices on a PCI bus, port I/O only (`vm/guest/pci.rs`, `virtio.rs`, `overlay.rs`) |
| Disks under firmware | one AHCI SATA controller, a port per disk, legacy interrupt (`vm/guest/ahci.rs`, `ata.rs`) |
| Keyboard, mouse | 8042 controller with a PS/2 keyboard and wheel mouse, interrupts 1 and 12 (`vm/guest/i8042.rs`) |
| Screen | 32 bit frame buffer in the RAM, named in the boot parameters or set up by firmware (`vm/guest/screen.rs`) |
| Network | legacy virtio network card, interrupt 3, and a translator (`vm/guest/netdev.rs`, `nat.rs`, `net/guest.rs`) |
| Vector registers | the guest's own x87, SSE and AVX state and XCR0 (XSAVE, AVX, AVX2), swapped on every entry |
| Console | 16550A at 0x3F8, interrupt 4 (`vm/guest/uart.rs`) |
| Clock | CMOS time of the host, UTC |

The source is in `kernel/src/vm/guest/` and `kernel/src/vm/hv/long.rs`; the processor part behind `vm/hv.rs` is `vm/svm.rs` (AMD) or `vm/vmx.rs` (Intel);
the command in `kernel/src/shellcmd/guest.rs`,
what it takes from the disks in `kernel/src/files/guestboot.rs`.

## UEFI firmware

    guest -f OVMF_CODE.fd -d disk.img

`-f` starts an unchanged OVMF (TianoCore EDK2) instead of a Linux kernel. DerpOS ships none: put the file on a volume,
from a distribution's `ovmf` package or the `edk2-x86_64-code.fd` that comes with QEMU. The guest starts at the reset
vector with a copy of the image that ends at 4 GiB; its console is the serial one. The firmware boots from the disks of
`-d` (a disk, a volume, or an image with or without a partition table), which sit on an AHCI controller, and, finding
nothing to boot, opens the UEFI shell, which runs a `startup.nsh`. Systems without virtio drivers can use these disks. At least 128 MiB; `-f` goes with `-m`, `-t`, `-d`, `-n`, `-g` and `-G`.

- There is no flash: the firmware keeps its variables (boot entries) in memory, and they are gone when the guest ends.
- A reboot resets the processors and devices, loads the firmware image again and keeps the memory and what was written
  to the disks, so variables survive it and an installer can go on. Input not yet taken is dropped. The time limit and
  Ctrl+] hold across reboots.
- With `-g` the machine has QEMU's `ramfb` (a `fw_cfg` file, `etc/ramfb`): OVMF's driver reserves guest memory for the
  picture, offers it as the graphics output (GOP) and names its place and size. DerpOS shows it only if it is a 32 bit
  picture of 320x200 to 1920x1200 that lies wholly in the guest's memory; the window takes its size. The firmware picks
  the size (`-G` sets only the window's first one). No driver is needed after the boot: the system keeps drawing into
  the same memory (Linux: `efifb` or `simpledrm`; Windows: the basic display driver).
- Keyboard and mouse are PS/2 devices, named in the ACPI tables (PNP0303, PNP0F13), for which Windows has its own
  drivers (`i8042prt`).
- A Linux that is not told otherwise may panic with "IO-APIC + timer doesn't work" on a slow host: give it
  `no_timer_check`, as the direct boot does.
- For the firmware the machine also has QEMU's `fw_cfg` (memory map and the ACPI tables through its table loader), the
  CMOS memory size, the PIIX3 ISA bridge and the PIIX4 power management function, and string port access. Reads of
  device addresses where nothing is (a TPM, an HPET) return all ones.

## Windows

Windows PE from a Windows 11 medium starts under `guest -f <OVMF> -g -d <disk>` and shows the setup screen. The disk has
a FAT32 volume with `efi/`, `boot/`, `bootmgr.efi` and `sources/boot.wim` of the medium. What it needed: MCE, MTRR and
MCA in CPUID with the MTRR registers; an APIC timer that counts as always running (no hypervisor bit, ARAT), as there
is no other clock it takes (no HPET, no periodic RTC interrupt); and CR8 writes carried out by the host while an
interrupt waits (`vm/hv/long.rs`). Not tried: the installation, more than one processor, and real hardware.

## Not yet

Changes of a disk that survive the run, a partition table around the disks of a directly booted Linux, more than 8 processors, x2APIC,
stored variables for the firmware, accelerated graphics,
incoming connections and IPv6 for the network, AMD-Vi and VT-d with device passthrough.

## Intel VT-x

Hardware task switches (task gates, `JMP`, `CALL` and `IRET` to a TSS) always leave a VT-x guest. The host carries them
out as the processor manuals say (`vm/hv/task.rs`): 16 and 32 bit TSSes, busy and NT bits, the faults of the checks
(before the switch in the old task, after it in the new one), error codes on the new stack, the T bit, virtual 8086
tasks. Not done: the accessed and dirty bits of the page tables for the TSS. AMD-V carries switches out itself.

QEMU's TCG does not emulate VMX, so VT-x is tested in [Bochs](https://github.com/bochs-emu/Bochs), which does: set
`BOCHS_DIR` to the folder of a Bochs that has `bochs` and `RELEASEX64_OVMF.fd` (the Windows release does) and run
`derptool regress --only vtx`; without it the group is skipped. `derptool bochs --work <dir> [--disk image] command...`
boots the built kernel there and types the commands; on Windows Bochs runs on a desktop of its own, so none of its
dialogs appears. Tried there: `vmtest`, the DOS and DPMI test programs, the misbehaving kernel images, a guest that
spins with interrupts off, hardware task switches (also on Bochs' AMD-V model, by hand; QEMU's AMD-V emulation
hangs where a switch faults after it), Alpine Linux on four processors (one taken offline and started again, reboot; with the
kernel of `derptool linuxvm`), and by hand OVMF with four processors to its shell. Not tried: real Intel hardware.

Every entry ends after 10 ms at the latest (the VMX preemption timer, where the processor has one). The host's own
timer interrupt does that already, whatever the guest's interrupt flag says; Bochs 3.1 does not when a guest is
entered with the flag clear, and without the preemption timer such a guest kept DerpOS for good (so did Linux with two
processors, whose second one spins that way). Bochs' AMD-V model has the same fault, which has no such way around;
AMD-V is tested in QEMU.

## Tests

`derptool regress --only guest` starts the OVMF of the test machine in the guest, boots made-up kernel images that
misbehave and, if `derptool linuxvm`'s Alpine files
(`.scratch/linux`, or `LINUXVM_CACHE`) are there, Alpine Linux, also as an installed system on a volume. A whole disk with a partition table boots on the AHCI
controller and stays unchanged. The loader
and the device models and the translator also have host tests
(`cargo test --manifest-path tools/derptool/Cargo.toml kerneltests`).

Processor start-up, the interrupts between processors and Linux on four of them are tested with one emulation thread
(`-accel tcg,thread=single`). Two faults of QEMU 11.1's SVM emulation (not of KVM or real processors) show there:

- With several emulation threads the whole test machine can triple fault: after `VMRUN` returns, a processor cannot
  fetch the next host instruction or its IDT, although CR3, CR4 and EFER are the host's and another processor with the
  same CR3 translates the same address.
- An interrupt injected into the guest can be delivered a second time later, with the guest's interrupts off:
  `helper_vmrun` leaves `exception_index` set for an injected interrupt. Linux then deadlocks in its interrupt handler
  and stops early in its boot (a few boots of ten under the firmware; then run the check again).
