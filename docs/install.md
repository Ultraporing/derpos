# Installing DerpOS: the disk layout

UEFI firmware can only start a program from a FAT file system on the EFI system partition (ESP). So DerpOS keeps
the ESP small and puts everything else on its own file system (issue #62):

| Partition | GPT type | Name | Holds |
|---|---|---|---|
| 1 | EFI system partition | `DBoot` (unless it has a label) | the loader `EFI/BOOT/BOOTX64.EFI` (signed for Secure Boot) and `derpos.res`, the screen size the firmware stage reads (it can only read FAT) |
| 2 | DerpFS (`2B19E5D2-438F-4091-BCD7-4EAB682C685D`) | `DSystem` (GPT name and DerpFS label) | `derpos.conf`, `derpos.users`, `drivers/`, start scripts (`boot.ds`, `terminal.ds`), `autorun.txt`, user data |

## Making a disk

`derptool sysdisk <img> <BOOTX64.EFI> [drivers=<folder>] [HOSTFILE=/path ...]` writes a new image in this layout
without starting QEMU: the ESP with the kernel (as `bootstick` makes it) and partition 2 formatted as DerpFS with
the type, the GPT name and the label `DSystem`. `HOSTFILE=/path` puts a host file onto DSystem (for example
`my.conf=/derpos.conf`), `drivers=<folder>` puts every file of the folder into `/drivers/` (names as the signed
manifest gives them; DerpFS names are case-sensitive). An image that exists only gets the new kernel on its ESP:
DSystem with settings and accounts stays. If anything fails while a new image is made, the image is deleted.

Run it from Git Bash with `MSYS_NO_PATHCONV=1`, or Git Bash turns `=/derpos.conf` into a Windows path.

The image is the 96 MiB test disk of `mkdisk` (DSystem has 16 MiB; the ESP still carries `mkdisk`'s two test files).
Writing it to a real stick is up to you: derptool never writes a disk.

## At the start

The kernel looks for the system volume on the disk it was started from: a partition other than the boot partition,
with the GPT type DerpFS and the name `DSystem` (GPT partition name or DerpFS label). A foreign stick cannot pose as
it, because only the boot disk is looked at. Then:

- **One, healthy**: the whole volume is checked (`derpfs/check.rs`: every tree node with checksum, generation and
  layout, the key order across nodes, every extent reference, no block used twice, no used block marked free).
  Settings, accounts, drivers and start scripts are read from it and saved to it. The start says
  `system: DSystem (d0p2) checked (...)`, and adds that a `derpos.conf` on the boot partition is ignored if there is
  one. `settings path` names it, `lsblk` marks it `[system volume]`, the explorer and every command call it
  `DSystem`. Nothing is looked for on the other partition: one place holds everything.
- **None**: everything stays on the boot partition, as in older installs. Nothing changes for them.
- **Damaged, or more than one**: the start says why (`system: DSystem (d0p2) cannot be used: ...`), and so does
  `settings path`. The system starts from the boot partition **read-only**: its `derpos.conf` is read if it has one,
  nothing is saved (settings, accounts), and the login stays closed ("nobody can log in"), so damaging
  the disk cannot turn the login off. Repair the volume on another machine (`derptool mkderpfs check`), or make it
  again.

## Writing DSystem

Every write is one DerpFS transaction (copy-on-write, with a disk flush before and after the superblock is written,
see [derpfs.md](derpfs.md)): after a power cut the volume holds the old or the new `derpos.conf` and `derpos.users`,
never half of one. While a console (shell or explorer) has DSystem mounted, the kernel does not write it for
settings or accounts (two drivers with two caches on one volume would destroy it); the same now holds for the boot
partition of the old layout.

DSystem can be mounted like any volume (`mount DSystem -w`). Its own files are guarded like the boot files of the
ESP: removing or renaming `derpos.conf` and `derpos.users` needs `-f`. It is never ejected, and `mkfs` refuses it
and the boot partition. `fsck <volume>` runs the start's check on any DerpFS volume that is not mounted.

## Moving an older install

There is no `install --migrate` in the kernel yet: moving the files needs a partition of the type DerpFS on the
boot disk, and the kernel neither changes partition tables nor sets labels. Until then, make a new disk with
`derptool sysdisk` and copy `derpos.conf` and `derpos.users` onto it (`HOSTFILE=/derpos.conf`). As long as there is
no DSystem, an old install keeps working unchanged.
