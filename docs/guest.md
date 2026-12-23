# Linux in a virtual machine (`guest`)

`guest [-m MiB] [-t seconds] [-c "kernel arguments"] [-d volume|image]... [-o system | <bzImage> [initrd]]` boots a
64-bit Linux under AMD-V (SVM) with nested paging (#26, design in #41): a serial console in RAM and virtio disks that
are never written. There is no network and no device of the host in the guest.

    guest                                      # the installed Linux, found by itself
    guest -o d1p2                              # another one, by volume or name (`lsos`)
    mount d1p1
    guest -d d0p3 -c "rdinit=/bin/sh" vmlinuz-virt initramfs-virt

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
writes fail with an I/O error. `-d` adds a disk: a volume (`lsblk`) or an image file.

- Keys go to the guest (also Ctrl+C); **Ctrl+]** stops it, as does `-t` after that many seconds.
- Without `-m` the guest gets half of the free memory, 128 MiB to 2 GiB.
- Kernel files given by path are read from any mounted volume. Command line: `console=ttyS0 reboot=k panic=-1
  nolapic noapic pci=off tsc=reliable tsc_early_khz=<host rate>` (`pci=conf1` with disks), then the arguments of the
  installed system and the `-c` text.
- `reboot -f` in the guest ends it (keyboard controller reset); so does a triple fault.
- Control sequences of the guest are removed from its output; a backspace erases only what the guest printed on the
  current line.

## What the guest sees

| Part | How |
| --- | --- |
| Memory | one zeroed block, mapped with 2 MiB nested pages at guest address 0; at most 3 GiB |
| Processor | one, 64-bit, started by the 64-bit Linux boot protocol (`vm/guest/boot.rs`) |
| CPUID | an allow list: no AMD-V, APIC, MTRR, XSAVE/AVX, MONITOR, RDTSCP, performance counters, speculation controls |
| MSRs | those swapped by VMLOAD/VMSAVE pass; EFER and PAT are checked; the rest reads 0 and ignores writes |
| Interrupts | two 8259A (`vm/guest/pic.rs`) |
| Timer | 8254 (`vm/guest/pit.rs`), and the time stamp counter |
| Disks | legacy virtio block devices on a PCI bus, port I/O only (`vm/guest/pci.rs`, `virtio.rs`, `overlay.rs`) |
| Vector registers | the guest's own x87, SSE and AVX state, swapped on every entry |
| Console | 16550A at 0x3F8, interrupt 4 (`vm/guest/uart.rs`) |
| Clock | CMOS time of the host, UTC |

The source is in `kernel/src/vm/guest/` and `kernel/src/vm/svm/long.rs`; the command in `kernel/src/shellcmd/guest.rs`,
what it takes from the disks in `kernel/src/files/guestboot.rs`.

## Not yet

Changes of a disk that survive the run, a partition table around the disks, a local APIC (not needed by Linux so far)
and more processors, ACPI and UEFI firmware (needed for Windows), network, graphics, AMD-Vi with device passthrough, XSAVE/AVX for the guest, VT-x.

## Tests

`derptool regress --only guest` boots made-up kernel images that misbehave and, if `derptool linuxvm`'s Alpine files
(`.scratch/linux`, or `LINUXVM_CACHE`) are there, Alpine Linux, also as an installed system on a volume. The loader
and the device models also have host tests
(`cargo test --manifest-path tools/derptool/Cargo.toml kerneltests`).
