# Volumes: names, aliases and the boot volume

Inside DerpOS every volume has an **id**: `dXpY`, partition Y of disk X (`d0p1`, `d1p2`). The id depends on the
port a disk sits on and on the order the controllers are found, so it can change when a disk is plugged in
elsewhere. People therefore see a **name**, and every command that takes a volume accepts the id, the alias or the
name.

![File explorer: the places with the aliases Docs and Archive, the id below each name, no Eject on the boot volume](screenshots/explorer-volumes.png)

## Installed systems (#74)

`lsos` and the explorer's top list show the operating systems found on the volumes: Windows (the kernel
`ntoskrnl.exe` and the `config\SYSTEM` hive, found by listing) and Linux (the name in `/etc/os-release`). Same names
get a number (`Windows #2`). A click on a system mounts all of its drives read-only (the first stays shown, the
others stay mounted in the background); below, the **Drives** list shows every volume, and a drive that is mounted
says `via <system>`. A drive can belong to several systems. A Windows lists the volume it was found on and the drives of its own `HKLM\SYSTEM\MountedDevices` (`lsos` prints
`C: d0p2, D: d1p1`, the letters of that installation; another Windows may use other letters for the same
partitions); A Linux lists the volumes of its `/etc/fstab` (`PARTUUID=`, `UUID=` and `LABEL=` entries; `lsos` prints `/home: d1p3`).
The Windows is named by the file version of its `ntoskrnl.exe` (Windows 7, 8, 8.1, 10, 11; 11 by build number 22000). Detection only reads; every volume is opened read-only.

![File explorer: the detected Windows with its user (as Bob) above the Drives list, the right-click menu lists the users of that Windows](screenshots/explorer-os.png)

### Users of a system

Each detected Windows lists its user folders (`C:\Users\<name>`, not `Public`/`Default`/`All Users`; read when the
system is detected, no mount needed). The explorer shows which one its programs run as (`(d0p1) as Bob`):
- **Right-click the system** lists its users; "Use <name>" makes that one the default (marked `*`) for programs started
  the normal way. Until DerpOS is started again; not saved yet.
- **Right-click a program, "Run as <name>"** starts that one program as that user; in the shell `run --as <name> file`.
- Without a choice: the user named like the logged-in DerpOS user, else the only one.

This is a choice of folder (`%APPDATA%`, `%USERPROFILE%`, ...), prepared for a real login with the guest system's own
accounts (docs/security.md, guest identities); it logs in to nothing and checks no rights.

### Windows programs and their drive letters

A Windows program gets the drive letters of **its own** installation: the system found on the volume the program
was started from (or the one whose drives list that volume) tells which volume is `C:`, `D:` and so on, so a game
on `D:` that reads `C:\Users\<you>\AppData` finds the folder of that Windows, and a second Windows with other
letters for the same partitions gets its own map. The program's file requests name a volume as `/@d1p2/path`
(`kernel/src/files/route.rs`): a volume that is not mounted yet is mounted **read-only** the first time (login
needed), the volume the program runs from stays current, and a write to such a volume is refused like everywhere
else. A letter the installation does not have gives "not found". Without a detected installation a drive letter is
dropped as before (everything lands on the one volume).

`%SystemRoot%`/`windir`, `%SystemDrive%`, `%ProgramFiles%`, `%ProgramData%`, `PATH`, and, when a user folder (profile, `C:\Users\<name>`) is
chosen, `%USERPROFILE%`, `%APPDATA%`, `%LOCALAPPDATA%`, `%TEMP%` and `%USERNAME%` are answered from that
installation by `GetEnvironmentVariableW` and `ExpandEnvironmentStringsW`. The profile is the only one under `\Users`,
or with several the one named like the logged-in DerpOS user (a convenience that only picks the folder; it is no login to
Windows and checks no rights). Not yet: the folder names from the
installation's registry (`ProfileList`), a real login with the Windows account (guest identity, docs/security.md), `\\server\share` paths, asking which installation
when a volume belongs to several: the Windows lying on the volume wins, then the one picked last in the explorer
(its list entry was clicked), else the first in `lsos` order.

## Which name is shown

The first that applies:

1. the **alias** the user gave the volume (`alias`, or "Set alias..." in the explorer),
2. the **label** of the file system (FAT12/16/32, ext2/3/4, XFS, btrfs, ISO 9660, LUKS2), else the **GPT partition
   name**, unless it is one that tools write by themselves ("Basic data partition", "EFI system partition", ...),
3. **`DBoot`** for the partition the system was started from (the firmware names it),
4. the id.

`DSystem` is the DerpFS system volume (#62, [install.md](install.md)): a partition of the disk the system started
from with the GPT type DerpFS and the GPT name or DerpFS label `DSystem`, found and checked by the kernel at the
start. It is called `DSystem` before any label rule, is marked `[system volume]` in `lsblk`, has no Eject, and
removing its `derpos.conf`/`derpos.users` needs `-f` like the boot files. A label `DSystem` on any other volume is
still dropped, so no foreign disk can take the name.
NTFS, exFAT and HFS+ labels are not read yet (they sit in files or directory entries, not at a fixed place).

The id stays visible: `lsblk` lists it first, the explorer shows it on the second line of each place, Properties
shows label, alias, id and GPT GUID.

```
derp> lsblk
d0  128 MiB
  d0p1  64 MiB  Windows/basic data  Games (alias of DERPTEST)
  d0p2  16 MiB  Linux filesystem
d1  128 MiB
  d1p1  64 MiB  Windows/basic data  DBoot  [started from here]
```

### Names from foreign disks

A label or a partition name comes from the disk and is hostile input. Before it is shown anywhere it is cleaned:
control characters (escape sequences, bell), characters that change the direction of text (U+202E turns
`gpj.exe` around), zero-width and other invisible characters and private use characters are dropped, runs of
spaces become one, and it is cut to 32 characters. A label that looks like an id (`d0p1`) or is `DBoot`/`DSystem`
is ignored, so a USB stick cannot pretend to be the boot volume or another disk. When a typed name is looked up,
the id wins over an alias and an alias over a label; a label that two volumes share is refused as ambiguous (use
the id).

## Aliases

```
alias                     list the aliases (and which volume each is on now)
alias <volume> <name>     give a volume an alias (replaces its old one)
alias -d <name|volume>    remove an alias
```

- An alias has 1 to 32 characters: letters A-Z and a-z, digits, space, `_`, `.` and `-` (not first, no double
  spaces). It cannot look like an id or be `DBoot` or `DSystem`.
- Names are unique and matched without case: an alias that another volume has as alias or label is refused.
- An alias is shown **instead of** the label but changes nothing on the disk. That is why it is called alias and
  not rename. Writing a label into the file system will be a separate, explicit action on a read-write mount.
- Aliases live in `derpos.conf`, section `[Volumes]`, keyed by the volume's **GPT partition GUID** (`gpt-...`) or,
  on disks without GPT, by the **serial number of its file system** (`fs-...`), never by the id. A volume with
  neither (a disk without partition table and without serial) cannot get an alias.
- `alias` changes the settings in memory; `settings save` writes them (the explorer saves at once when it can).
  The section is always written as a whole, so a removed alias stays removed.
- At most 32 aliases. A hand-edited line with a bad key, a bad name or a repeated one is reported by `settings
  load` with its line number and ignored.

```
[Volumes]
gpt-6f0e1c2a-4b1d-4e55-9f2a-0c8d7e6b5a49 = Games
fs-fat-1234abcd = Old stick
```

`Storage.Mount` takes an alias too (`settings set Storage.Mount "Games -w"`), which, unlike the id, stays right when
the disk moves to another port.

## Several volumes at once (#38)

A `-w` entry never replays an unfinished ext4 journal at the start (mount it by hand with `-w`), and no ext4 volume
is written while a swap partition, or a swap file at a usual path, holds a hibernation image.

`Storage.Mount` takes a list of up to 8 volumes separated by commas, each with its own `-w`:
`settings set Storage.Mount "Games -w, Music, d2p1"`. At the start (with a login: after logging in) every volume
of the list is mounted; the first becomes the **current** volume (paths, `ls`, `cd` and the explorer mean it), the
others stay mounted in the background, each with its own driver, cache and claim (a read-write volume held on one
console cannot be mounted on another). A volume that is missing or refused is reported and skipped.

- `mount` without a name lists the mounted volumes, the current one marked `[current]`.
- `mount <volume>` with a volume held in the background switches to it without reading the disk again (its folder
  is kept); with another `-w` than it has, it is written back and mounted again. Any other volume replaces the
  current one as before; the others stay.
- `mount <volume> <path> [-w]` attaches a volume at a path of the tree, see "Mount points" below.
- `umount <volume>` writes back and unmounts one volume; if it was the current one, the next mounted volume becomes
  current (`now on d1p1`). `umount` without a name unmounts all of them, and so do power off, `lock`, the duress
  wipe and closing a mux pane.
- A disc that is changed or taken out under the current volume unmounts it (nothing written) and also writes back
  and unmounts the volumes held in the background: a command halfway through must not go on on another volume.
- The explorer shows the current volume and marks every mounted one in the places (a green stripe); clicking a place
  that is held switches to it (a read-write one stays read-write), Eject unmounts only the
  shown volume.
- Rule kept for safety: while anything is mounted, one volume is current. Commands that write the boot partition
  themselves (`settings save`, `user`, `drivers update`, saving an alias) still see "a volume is mounted" and refuse,
  so the boot partition never has two writers.

Still open: the list is one for the whole system (settings are not per account yet).

## Mount points (#16)

`mount <volume> <path> [-w]` attaches a volume at a path (`mount Games /mnt/games`; at most 8 per console, the current
volume stays the current one, the volume is read-only without `-w`). `umount <path>` detaches it, the volume stays
mounted; `umount <volume>` unmounts it and its mount points go with it. The path need not exist on the current volume.

- Everything follows mount points: the shell's file commands, `>` and `>>`, scripts, Tab completion, `edit`, the
  explorer and programs. One function decides which volume a path is on (`Files::spot`, `kernel/src/files/route.rs`).
- A listing shows a mount point as a folder, also the folders on the way to it (`/mnt`) if the volume has none.
- `.` and `..` are taken out of a path before the lookup, and a symbolic link is followed only inside its own volume:
  neither leads out of a mounted volume. Boot files and DerpOS's own files are guarded by their place on their volume.
- `cp` and `mv` work from one volume to another. Such a move copies, compares the copy with the original and only then
  removes the original; if anything fails, the original stays. A folder with symbolic links in it is not moved
  that way, and nothing is moved from a read-only volume.
- `rm` and `mv` refuse a mount point and a folder above one. `cp -r` does not copy the volumes mounted below the folder
  (it says so); `find` and `du` do look into them.
- A volume can be the current one and at a mount point at the same time; nothing is copied or moved onto itself.
- A copy that fails (no room, read error) leaves no half file, and a file it was to replace stays: large files are
  written under a spare name (`DERPC000.TMP`) first on FAT32, elsewhere the driver finds the room before it replaces.
- `mount <volume> -w` on a volume that is mounted read-only keeps its mount points; `umount <volume>` drops them.
- Copying and removing stop at 32 nested folders, before anything is changed (a made disk can hold a loop).
- When a mount point goes, a shell whose folder is in it is put back to `/`.
- `Storage.Mount` keeps mount points for the next start: `settings set Storage.Mount "Games -w, Music /mnt/music, d2p1
  /mnt/stick -w"`. The first volume without a path is the current one. A path in it has no comma.
- A terminal window of the desktop starts with the desktop's mount points; what is attached later is only there where
  `mount` was typed. In the explorer, "Remount read-write" works for the current volume only.
- For a program a move between volumes fails as on Linux (`EXDEV`), so that it copies itself.

In the explorer, right-click a place: **Set alias...** opens a box for the alias (empty removes it), **Properties**
shows name, alias, label, id, GUID, file system, size and partition type.

## The boot volume (#61)

The partition the system was started from (the EFI system partition with the kernel, `derpos.conf`,
`derpos.users` and the autostart scripts) is used like any other volume: it is listed, can be mounted read-only or
read-write (`mount DBoot -w`, or the explorer's "Remount read-write..."), and files can be created, edited and
removed. Two things differ:

- **No eject.** The explorer shows no Eject button for it, and `eject` refuses its drive. Unmounting (`umount`)
  still works; saving settings needs it.
- **Boot files need a second word.** These changes are refused unless the shell command has `-f`, and the explorer
  asks "Yes, change the boot file ..." first:
  - writing, removing or renaming an EFI program, `/EFI/**/*.efi`: the DerpOS kernel `EFI/BOOT/BOOTX64.EFI`, and
    the boot managers of other systems on a shared partition,
  - removing or renaming `/EFI` or anything in it,
  - removing or renaming `derpos.conf` or `derpos.users` (writing them needs no `-f`, they stay editable).

  `-f` is understood by `rm` (`rm -f`, `rm -rf`), `write -f`, `cp -f` and `mv -f`, and counts for that one command.
  Programs, the DOS machine and the editor reach the files through the same place and are refused; they have no
  `-f`. On a Secure Boot machine a replaced kernel must be signed again, see [secureboot.md](secureboot.md).

## Writing btrfs

Reading, writing and cutting a file in pieces look only at the extents around each piece, so very fragmented files
work too. Removing or shortening a file of more than 65536 extents goes in several transactions, from its end: after a
power cut in between, the file is still there, shorter than before but not shorter than asked for. Replacing the
whole content of a file of more than about a million extents in one write is refused.

`mount <volume> -w` writes btrfs on one device with crc32c checksums and the free space tree (what `mkfs.btrfs`
and current distributions make). Files and folders can be created, removed, renamed and moved (within one
subvolume; elsewhere the data is copied), and files written at any place. Every change is one transaction: new
blocks go to free space, then the superblocks are switched, so an interrupted change leaves the old state.

Subvolumes with snapshots (a root kept by snapper or Timeshift) are written like any other, and writable
snapshots too: a shared block or extent is copied, never written over, and the back references and counts follow
as Linux keeps them, so the other snapshots stay as they were (also after a `btrfs balance`). Where a snapshot's
source had a nested subvolume there is an empty folder, as in Linux: it takes no files, can be removed, and its
name is then free.

When the data or metadata block groups fill up, DerpOS allocates another chunk from the unused part of the device,
with the profile (single or DUP) of the chunks there are. It does not allocate system chunks.

What is refused, with a message, and changes nothing:

- read-only subvolumes (snapper makes its snapshots read-only), subvolumes being deleted, volumes with quotas,
  mixed block groups, a log that needs replay,
  other checksum kinds, other profiles than single and DUP, unknown features, an unfinished balance;
- creating or removing subvolumes; immutable and append-only files and folders;
- rewriting a part of a file whose data does not match its checksum;
- a full volume: no free space in the chunks and no room on the device for another one.

Written data is not compressed. Files keep their no-copy-on-write and no-checksum settings for new files made in
such folders; extended attributes of a folder (default ACLs) are not inherited.

## Writing XFS

`mount <volume> -w` changes XFS version 5: files and folders can be created, removed, renamed and moved (within the
volume), and files of any size written, extended and cut short. New data always goes to new blocks (copy on write),
so shared (reflinked) files can be changed and removed; their reference counts are kept, as are the free space,
inode, reverse map and reference count B+trees. New chunks of inodes are allocated as needed.

**Crash safety.** Every operation is one transaction in the XFS log: the changed metadata blocks are written to the
log first, then in place, then the log is closed with an unmount record. File data is on disk before the log record.
After a power cut Linux replays the log at the next mount and the operation is there as a whole or not at all.
DerpOS does not replay XFS logs itself: `mount -w` of such a volume fails with a message until Linux has mounted it
cleanly. Without `-w` it mounts, and shows the state before the replay, which may be half written.

Block sizes of 1, 2 and 4 KiB are written, with directory blocks of 4 (the `mkfs.xfs` default), 8 or 16 KiB. Such a directory
block that Linux spread over separate blocks stays where it is, so names can be removed from a full volume.

Parent pointers and the metadata directory (both defaults of `mkfs.xfs` 7) are written too: each name of a file is
also kept as an attribute in its inode, and the data moves over if a longer name needs the room. Attributes that no
longer fit into the inode are Linux's business: such a file (with many hard links, or large other attributes) cannot
be renamed or lose one of several names; removing its last name works if they are not in an attribute tree. The names
leave the data of a file at least 56 bytes of its inode (a longer name than that is refused). There an extent tree has
three leaves at most: about 750 extents (about 170 with 1 KiB blocks) instead of 5000 for a file or folder whose names
and attributes take that much room.

Refused for writing, with a message (reading still works): XFS version 4, blocks larger than 4 KiB, directory
blocks larger than 16 KiB, quotas, a realtime device, an external log, case-insensitive names and unknown
features. Refused per operation: immutable and append-only files, a file whose
free space is so fragmented that it would need more than about 5000 extents (about 1100 with 1 KiB blocks), extended attributes too large to
remove, a damaged structure (checksums are verified before anything is changed). Extended attributes of new files are
not created (no SELinux label). Empty inode chunks are not given back.

## Writing HFS+

`mount <volume> -w` changes HFS+ and HFSX: files and folders can be created, removed, renamed and moved, and files of
any size written, extended and cut short (the whole data fork is written anew to free blocks). The catalog and extents
B-trees grow when needed, and both volume headers are written.

**Crash safety.** An operation collects its metadata changes in memory, so one that is refused or fails while being
planned changes nothing. On a journaled volume (the macOS default) they go into the journal first, then to their places,
and the journal is emptied: after a power cut the change is there as a whole or not at all. `mount -w` replays a journal
that holds changes (from DerpOS or from macOS); reading such a volume without `-w` is refused if it was not unmounted
cleanly. Without a journal the volume header says "not unmounted" while they are written: after a power cut in that
moment, check the volume with `fsck.hfsplus` or macOS before writing again. A journal that was never used (a freshly
formatted volume) is set up by the first `mount -w`.

Refused for writing, with a message (reading still works): a journal on another device, a damaged one, one that macOS
wrote further than its header says (let macOS replay it), volumes that are locked or (without a journal) were not
unmounted cleanly (these are not mounted at all), damaged or unusual B-trees, a second volume header that does not match. Refused per operation: hard links, compressed (decmpfs) files,
locked and immutable items, removing an item with extended attributes, names with characters whose stored form DerpOS
does not know (it creates Latin-1, common punctuation and CJK), and a B-tree that would need more than eight extents.
The old HFS wrapper is not read.

## Power cuts

`tools/fshost` records every write the btrfs, XFS and HFS+ drivers make and rebuilds the disk as a power cut can
leave it: at each write, with writes since the last flush missing or torn (the regress and CI run tries a sample of
these cuts; the command below all of them). Where DerpOS still writes to such a volume
it shows the state before or after the change. Where it refuses, the file system's own tools take over: Linux replays
the XFS log (the change is there as a whole or not at all); an HFS+ volume without a journal needs `fsck.hfsplus`, and
the change under way may be incomplete. Sample images were checked with `btrfs check
--check-data-csum`, `xfs_repair -n` and `fsck.hfsplus`:

    cargo run --release --manifest-path tools/fshost/Cargo.toml -- powercut xfs <image> --keep <folder> <every>

## Reading APFS

APFS (macOS) is read only; `mount -w` is refused. The driver follows Apple's "Apple File System Reference": the
newest checkpoint superblock, the container's and the volume's object map, the file system tree. Every object's
Fletcher-64 checksum is verified, and every search through a tree is bounded.

A container with one volume shows that volume. With several, `/` lists them as folders by their names (a name that
is there twice gets a number).

Read: folders, files (also sparse, hard linked and in many extents) and symbolic links, on volumes that ignore case
and on case-sensitive ones. Names are compared as stored, without Unicode normalization.

Refused:

- encrypted volumes (FileVault),
- sealed volumes (the macOS system volume of macOS 11 and later; the data volume is not sealed),
- Fusion drives,
- transparently compressed files (their format is not in Apple's reference),
- volumes and containers with features the driver does not know.

Snapshots are not shown, and `df` has no free space figure for APFS.

Tested on 16 MiB images made with `mkapfs` of [apfsprogs](https://github.com/linux-apfs/apfsprogs), filled through
the Linux driver linux-apfs-rw and checked with `apfsck` (`tools/fixtures/apfs`, `derptool regress --only apfs`), not
yet on a volume written by macOS.

ReFS (Windows) stays recognized and named only: Microsoft publishes no specification of its on-disk format.
