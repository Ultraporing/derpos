//! Groups of disks and file systems: controllers, mounting, detected systems, volumes and DSystem.

use super::*;

pub const DISK_BENCH: Group = Group {
    name: "disk-bench",
    needs: PROGS | COPY,
    heavy: false,
    weight: 15,
    checks: &[
        "disk-bench: reads straight from the driver and through the cache",
        "disk-bench: no write on a read-only mount",
        "disk-bench: writes a temporary file and removes it",
    ],
    run: g_disk_bench,
};

pub const BENCH_CONTROLLERS: Group = Group {
    name: "bench-controllers",
    needs: 0,
    heavy: true,
    weight: 15,
    checks: &[
        "bench-controllers: bench disk on NVMe, AHCI and USB",
        "bench-controllers: a 32 MiB file reads back unchanged on each controller",
    ],
    run: g_bench_controllers,
};

pub const AUTOMOUNT: Group = Group {
    name: "automount",
    needs: PROGS | COPY,
    heavy: false,
    weight: 25,
    checks: &[
        "automount: the volume is there after the start",
        "automount: only a volume name is accepted",
        "automount: -w mounts read-write and survives save and load",
        "automount: a list mounts every volume, the first is current",
        "automount: mount switches to a volume held in the background and back",
        "automount: umount <volume> lets one go and the next one becomes current",
        "automount: a list of up to 8 is accepted, another separator is not",
        "automount: an entry with a path becomes a mount point at the start, a bad path is refused",
    ],
    run: g_automount,
};

pub const OSDETECT: Group = Group {
    name: "osdetect",
    needs: PROGS | COPY,
    heavy: false,
    weight: 15,
    checks: &[
        "lsos: a disk without a system reports none",
        "lsos: Windows is found by its kernel and SYSTEM hive",
        "lsos: Linux is found and named from os-release",
        "lsos: the mounts of its fstab name the volume by label",
        "programs: a /@volume/ path reaches another volume, mounted read-only on first use, the current one stays",
        "programs: a volume that is not there is refused, and a path through /@volume/ cannot write a read-only volume",
        "mount points: a program reaches a volume through its mount point, .. cannot leave it",
        "mount points: the other way, a taken path and the root are refused, mount lists the point, umount detaches it",
        "mount points: the points of a volume go when it is unmounted, a later mount is not reachable through them",
        "mount points: ls shows them in their parent folder, cd, pwd, cat and find follow them",
        "mount points: redirection and write -a go to the mounted volume",
        "mount points: DerpOS's own files on a mounted volume stay closed to programs",
        "mount points: cp and mv work across volumes, files, folders and a file of 3 MB",
        "mount points: rm -r and mv of a mount point or a folder above it are refused, the volume keeps its files",
        "mount points: umount puts a shell that stands in the mount point back to the root",
        "mount points: a volume that is current and at a mount point: nothing is moved or copied onto itself",
        "mount points: a read-only one takes no writes, and a move from it leaves no copy",
        "desktop explorer: a mount point is listed as a folder and opens the mounted volume, a terminal has it too",
        "copy to a full FAT32 volume: no half file, the old file and the source stay, with room it is replaced",
        "copy to a full exFAT volume: no half file, the old file stays, no cluster is lost",
        "mount points: a volume mounted again read-write keeps them, after umount they are gone",
        "desktop explorer: a detected system is listed above the drives and a click mounts its drive, a right click picks the user",
    ],
    run: g_osdetect,
};

pub const FS_AHCI: Group = Group {
    name: "fs-ahci",
    needs: 0,
    heavy: false,
    weight: 45,
    checks: &[
        "ahci: FAT32 write and re-read",
        "ahci: FAT32 structure",
        "ahci: completion interrupts arrive",
        "cp -r copies a folder tree",
        "mv moves a file into a folder",
        "touch, wc and head",
        "rm -r removes folders",
        "rm -r / is refused",
        "positional I/O (peek, poke, truncate)",
        "long names survive a remount",
        "long name with Unicode in a folder",
        "quoted name with a space",
        "FAT timestamp from the clock (N s off)",
        "long name removed, bad name refused",
        "FAT32: range I/O (peek, poke, truncate) matches the model",
        "FAT32: structure after range I/O",
        "FAT32 (wide): range I/O (peek, poke, truncate) matches the model",
        "FAT32 (wide): structure after range I/O",
        "exFAT: range I/O (peek, poke, truncate) matches the model",
        "exFAT: structure after range I/O",
        "exFAT: a read in the middle of a fragmented file",
        "exFAT: further reads of a fragmented file, forward and back",
        "exFAT: a read after the file was replaced gets the new one",
        "exFAT: a read after the file was cut and grown gets the new data",
        "exFAT: a read after the file was removed finds none",
        "exFAT: structure after the changes between reads",
        "exFAT: lsblk shows the label of the volume",
        "DerpFS: write and re-read",
        "DerpFS: non-ASCII names round-trip",
        "DerpFS: structure",
    ],
    run: g_fs_ahci,
};

pub const FS_NVME: Group = Group {
    name: "fs-nvme",
    needs: 0,
    heavy: false,
    weight: 8,
    checks: &["nvme: FAT32 write and re-read", "nvme: FAT32 structure", "nvme: completion interrupts arrive"],
    run: g_fs_nvme,
};

pub const FS_USB: Group = Group {
    name: "fs-usb",
    needs: 0,
    heavy: false,
    weight: 8,
    checks: &[
        "usb: FAT32 write and re-read",
        "usb: FAT32 structure",
        "usb: transfer interrupts arrive",
        "usb: a key press raises the input interrupt",
    ],
    run: g_fs_usb,
};

pub const FS_UAS: Group = Group {
    name: "fs-uas",
    needs: 0,
    heavy: false,
    weight: 20,
    checks: &[
        "uas: a disk plugged in runs on UAS with streams",
        "uas: FAT32 write and re-read",
        "uas: FAT32 structure",
        "uas: an 8 MiB file reads and copies unchanged",
        "uas: bench disk runs, the device stays",
        "uas: pulled out during transfers under its mounted volume, the shell goes on",
        "uas-hs: a disk plugged in runs on UAS at high speed",
        "uas-hs: FAT32 write and re-read",
        "uas-hs: FAT32 structure",
        "uas-hs: an 8 MiB file reads and copies unchanged",
        "uas-hs: bench disk runs, the device stays",
        "uas-hs: pulled out during transfers under its mounted volume, the shell goes on",
    ],
    run: g_fs_uas,
};

pub const FS_4K: Group = Group {
    name: "fs-4k",
    needs: 0,
    heavy: false,
    weight: 6,
    checks: &["4K sectors: partitions found", "4K sectors: FAT32 write and re-read"],
    run: g_fs_4k,
};

pub const FS_IMAGES: Group = Group {
    name: "fs-images",
    needs: IMAGE,
    heavy: false,
    weight: 50,
    checks: &[
        "ext4: mount",
        "ext4: sums",
        "ext4: 300 files listed",
        "ext4: non-ASCII name listed",
        "ext4: non-ASCII name round-trip",
        "ext4: poke across a block boundary",
        "ext4: poke past the end leaves a gap of zeros",
        "ext4: truncate cuts, truncate grows with zeros",
        "ext4: poke inside a big file keeps its size",
        "ext4: file with several extents",
        "ext4: truncating a file with several extents",
        "ext4: several-extent changes survive a remount",
        "ext4: positional changes survive a remount",
        "NTFS: mount",
        "NTFS: sums",
        "NTFS: 300 files listed",
        "NTFS: non-ASCII name listed",
        "NTFS positional writes ran",
        "NTFS positional writes: structure, sizes and content checked from outside",
        "NTFS read_at: ranges over clusters, fragments, gaps and the end",
        "NTFS stat sizes",
    ],
    run: g_fs_images,
};

pub const VOLUMES: Group = Group {
    name: "volumes",
    needs: 0,
    heavy: false,
    weight: 60,
    checks: &[
        "volumes: lsblk shows DBoot for the boot partition and the label of the others",
        "volumes: a hostile label and partition name are shown without control and direction characters",
        "alias: set, listed, mount by alias",
        "alias: a name taken by another volume, a bad character and an id are refused",
        "alias: removed with -d",
        "boot volume: kernel and boot files are refused without -f",
        "boot volume: other files are written as on any volume, -f lets a boot file through",
        "boot volume: the drive the system started from is not ejected",
        "boot volume: a trailing dot does not get past the guard",
        "selftest: volume names, hostile labels, boot file guard",
        "alias: kept in derpos.conf across a restart, a removed one stays removed",
        "alias: names match without case",
        "alias: Tab completes an alias after mount",
    ],
    run: g_volumes,
};

pub const SYSTEM: Group = Group {
    name: "system",
    needs: 0,
    heavy: false,
    weight: 90,
    checks: &[
        "system: DSystem on the boot disk holds the settings, lsblk names it",
        "system: settings save and user add write DSystem",
        "system: mounted as DSystem, its own files guarded",
        "system: the ESP holds only the loader and keeps its boot file guard",
        "system: fsck checks DSystem, mkfs and eject refuse it",
        "system: DSystem is clean after the writes, with the settings and the accounts",
        "system: settings and accounts on DSystem survive a restart",
        "system: a damaged DSystem (superblocks) leaves the system read-only and closed, with a message",
        "system: a damaged DSystem (root node) leaves the system read-only and closed, with a message",
        "system: the explorer shows DSystem without Eject",
        "system: corrupted DerpFS volumes are refused or read without bringing the kernel down",
    ],
    run: g_system,
};
