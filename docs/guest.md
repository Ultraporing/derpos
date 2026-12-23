# Linux in a virtual machine (`guest`)

`guest [-m MiB] [-t seconds] [-c "kernel arguments"] [-d volume|image]... [-g | -G WxH] [-n] [-o system | <bzImage> [initrd]]`
boots a
64-bit Linux under AMD-V (SVM) with nested paging (#26, design in #41): a serial console in RAM and virtio disks that
are never written. There is no device of the host in the guest; screen and network only when asked for.

    guest                                      # the installed Linux, found by itself
    guest -o d1p2                              # another one, by volume or name (`lsos`)
    mount d1p1
    guest -d d0p3 -c "rdinit=/bin/sh" vmlinuz-virt initramfs-virt

## Screen, keyboard and mouse

`-g` (1024x768) or `-G WxH` (320x200 to 1920x1200), only on the desktop, gives the guest a frame buffer and shows it
in a window. Linux uses it as its console and as `/dev/fb0` (`simpledrm`); the serial console stays in the terminal.
The keys and the mouse of the window go to the guest's PS/2 keyboard and mouse; a click keeps the pointer inside until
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
| Keyboard, mouse | 8042 controller with a PS/2 keyboard and wheel mouse, interrupts 1 and 12 (`vm/guest/i8042.rs`) |
| Screen | 32 bit frame buffer at the top of the RAM, named in the boot parameters (`vm/guest/screen.rs`) |
| Network | legacy virtio network card, interrupt 3, and a translator (`vm/guest/netdev.rs`, `nat.rs`, `net/guest.rs`) |
| Vector registers | the guest's own x87, SSE and AVX state, swapped on every entry |
| Console | 16550A at 0x3F8, interrupt 4 (`vm/guest/uart.rs`) |
| Clock | CMOS time of the host, UTC |

The source is in `kernel/src/vm/guest/` and `kernel/src/vm/svm/long.rs`; the command in `kernel/src/shellcmd/guest.rs`,
what it takes from the disks in `kernel/src/files/guestboot.rs`.

## Not yet

Changes of a disk that survive the run, a partition table around the disks, a local APIC (not needed by Linux so far)
and more processors, ACPI and UEFI firmware (needed for Windows), accelerated graphics, incoming connections and
IPv6 for the network, AMD-Vi with device passthrough, XSAVE/AVX for the guest, VT-x.

## Tests

`derptool regress --only guest` boots made-up kernel images that misbehave and, if `derptool linuxvm`'s Alpine files
(`.scratch/linux`, or `LINUXVM_CACHE`) are there, Alpine Linux, also as an installed system on a volume. The loader
and the device models and the translator also have host tests
(`cargo test --manifest-path tools/derptool/Cargo.toml kerneltests`).
