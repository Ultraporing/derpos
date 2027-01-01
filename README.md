# DerpOS

[![ci](https://github.com/Ultraporing/derpos/actions/workflows/ci.yml/badge.svg?branch=master)](https://github.com/Ultraporing/derpos/actions/workflows/ci.yml)
[![release](https://github.com/Ultraporing/derpos/actions/workflows/release.yml/badge.svg)](https://github.com/Ultraporing/derpos/actions/workflows/release.yml)
[![nightly](https://github.com/Ultraporing/derpos/actions/workflows/nightly.yml/badge.svg)](https://github.com/Ultraporing/derpos/actions/workflows/nightly.yml)
[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/Ultraporing/derpos/badge)](https://scorecard.dev/viewer/?uri=github.com/Ultraporing/derpos)
[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/18186/badge)](https://www.bestpractices.dev/projects/18186)

**DERP** stands for **D**isk **E**xchange **R**untime **P**latform: a system that reads the disks of other
operating systems and runs their programs.

An own x86-64 operating system for modern PCs, written in Rust, that boots directly via
UEFI. Documentation: [wiki](https://github.com/Ultraporing/derpos/wiki). Goals and status: [ROADMAP.md](ROADMAP.md). Branch workflow:
[CONTRIBUTING.md](CONTRIBUTING.md). Questions, ideas and what runs for you: [Discussions](https://github.com/Ultraporing/derpos/discussions);
bugs and planned work: [Issues](https://github.com/Ultraporing/derpos/issues).

It started as an experiment with https://littleosbook.github.io; that 32-bit
GRUB/Bochs version remains in the history (branch `master` up to commit 805f677).

**Experimental.** Tested in QEMU only. Do not give it write access to disks with
data you care about.

| **Desktop** | **Installed systems in the explorer** |
|---|---|
| ![Desktop with a terminal and the file explorer](docs/screenshots/desktop.png) | ![File explorer: the detected Windows above the Drives list](docs/screenshots/explorer-os.png) |
| **Task Manager: processes** | **Text mode** |
| ![Task Manager: programs with PID, owner, CPU, memory, threads and state, End task](docs/screenshots/taskmgr-processes.png) | ![Text mode: disks, files, four CPUs](docs/screenshots/text-mode.png) |

<details>
<summary>More Screenshots</summary>

| **Start menu** | **Keyboard settings** |
|---|---|
| ![Start menu with task manager, terminal, file explorer, settings, text editor and power](docs/screenshots/start-menu.png) | ![Settings: keyboard languages and layouts](docs/screenshots/settings-keyboard.png) |
| **Date and time** | **Time zone** |
| ![Settings: clock, automatic time and time server](docs/screenshots/settings-date-time.png) | ![Settings: time zone picker with a world map](docs/screenshots/settings-time-zone.png) |
| **Display** | **Auto localisation** |
| ![Settings: display with rotation, zoom and resolution](docs/screenshots/settings-display.png) | ![Settings: auto localisation](docs/screenshots/settings-location.png) |
| **Sound settings** | |
| ![Settings: sound card, outputs and volumes](docs/screenshots/settings-sound.png) | |
| **Windows message box** | |
| ![A Windows program's message box with Yes, No and Cancel on the desktop](docs/screenshots/win-messagebox.png) | ![A 16-bit Windows program's window with text and a filled rectangle](docs/screenshots/win-16bit.png) |
| **A Linux program's window (Wayland)** | |
| ![An unmodified LVGL demo in a window of the desktop](docs/screenshots/wayland.png) | |
| **Process monitor (`top`)** | **Explorer context menu** |
| ![top: CPU load bars, memory and the thread list](docs/screenshots/top.png) | ![Right-click menu on a file of a read-only volume: Rename and Delete greyed, Remount offered](docs/screenshots/explorer-context-menu.png) |
| **Guest with UEFI firmware** | |
| ![Linux, started by OVMF in a virtual machine, printing into the firmware's screen in a desktop window](docs/screenshots/guest-firmware.png) | |
| **Text editor (desktop)** | **`edit` (text mode)** |
| ![Text editor with Save, Save As and Remount on a read-only volume](docs/screenshots/text-editor.png) | ![edit in text mode: nano-like editor with status line, key help and Markdown highlighting](docs/screenshots/edit.png) |
| **Scroll bar** | **Unlocking a LUKS volume** |
| ![Terminal with the scroll bar: dark track, arrow at each end, thumb being dragged](docs/screenshots/scrollbars.png) | ![File explorer: a locked LUKS volume asks for its passphrase, shown as stars](docs/screenshots/explorer-unlock.png) |
| **Virtual consoles** | **Colored output** |
| ![Console 2 with its own prompt, variables and the tty list](docs/screenshots/consoles.png) | ![ls, cat of a DerpScript and an INI file, grep and the command line in color](docs/screenshots/highlight.png) |
| **Rat theme** | **German desktop** |
| ![The rat theme: brown window frames and pink accents, a rat with a bike helmet and its cheese on a kitchen counter as wallpaper, the rat's head on the start button](docs/screenshots/start-menu-rat.png) | ![Start menu, taskbar clock and window titles in German](docs/screenshots/start-menu-de.png) |
| **Volume names and aliases** | **Terminal multiplexer (`mux`)** |
| ![File explorer: places named by alias (Docs, Archive) with the id below, no Eject on the boot volume](docs/screenshots/explorer-volumes.png) | ![mux: three panes with their own shells, borders and the status line](docs/screenshots/mux.png) |
| **Task Manager: performance** | **Boot screen** |
| ![Task Manager: graphs of the last minute for every CPU, memory, disk and network](docs/screenshots/taskmgr-performance.png) | ![Boot screen: the rat with its bike helmet and the name DerpOS](docs/screenshots/boot.png) |
| **Rat theme and German in the explorer** | **German right-click menu** |
| ![File explorer in the rat theme with German buttons; both mounted volumes carry a green stripe](docs/screenshots/explorer-rat-de.png) | ![German right-click menu of a file in the explorer in the rat theme](docs/screenshots/context-menu-de.png) |

</details>

More: [CHANGELOG.md](CHANGELOG.md), [SECURITY.md](SECURITY.md).

## Requirements (Windows)
- QEMU with the bundled EDK2 firmware (default `F:\qemu`, override with `QEMU_DIR`)
- [rustup](https://rustup.rs), then `rustup target add x86_64-unknown-uefi x86_64-unknown-none x86_64-pc-windows-msvc i686-pc-windows-msvc x86_64-unknown-linux-musl i686-unknown-linux-musl` (instead of the 32-bit Windows target, `DERP_I686_WIN_SYSROOT` may name an unpacked
  `rust-std-i686-pc-windows-msvc`)
- Test tools: derptool (Rust, std only; `cargo build --release --manifest-path tools/derptool/Cargo.toml`)

An earlier C version of the kernel is kept under the tag `c-reference`.

## Build and run
    tools\run\run.bat

To attach a test disk (FAT32 and an empty Linux partition):

    tools/derptool/target/release/derptool mkdisk disk.img
    tools\run\run.bat -drive format=raw,file=disk.img,if=none,id=data -device ide-hd,drive=data,bus=ide.1

Then in the DerpOS shell: `lsblk`, `mount d1p1 -w`, `ls` (d0 is the system disk).

To see the real disks of the PC (partitions and installed systems), start `tools\run\run-hardware.bat` with "Run as
administrator"; `run-hardware.bat 0 2` attaches only those disks. Nothing is written to them: QEMU keeps writes in a
temporary file (`snapshot=on`).

## Features
- Boots with Secure Boot enabled once your key is trusted; signing tool included
  (tested in QEMU only), see [docs/secureboot.md](docs/secureboot.md)
- UEFI boot, framebuffer text console mirrored to COM1, kernel panic and exception reports
- Boot screen with the DerpOS rat while the drivers start (at least 1.5 seconds). The rat pictures were made by Claude with the image model FLUX.2 klein 4B
- Display: the firmware's framebuffer; the standard VGA card of QEMU (and `bochs-display`) changes the resolution at
  run time (`display mode 1024x768`, Settings > Display on a 15 s trial that goes back unless kept); the virtio-gpu
  (QEMU `virtio-vga`/`virtio-gpu-pci`) does too, with only changed
  rectangles sent, and several screens of the device are listed and mirrored
- Own GDT/TSS, IDT, page tables and stack, local APIC timer; device memory is mapped
  uncached, the framebuffer write-combining
- Kernel heap over all usable RAM (tested in QEMU up to 48 GiB)
- Write-through block cache (16 MiB per disk) with read-ahead
- User mode: `run` starts a static 64-bit ELF program (position independent, or linked at a fixed address
  between 2 MiB and 1 GiB) in its own
  address space. First system calls of the Linux ABI: open, read, write, lseek, close (files are held in memory),
  exit, mmap (anonymous and private copies of files), munmap, mprotect and mremap, which give memory back and set
  exactly the rights asked for, on every CPU,
  nanosleep, getpid, sched_yield, arch_prctl, poll, select, epoll, eventfd, timerfd and signalfd (64-bit). A
  faulting program is stopped
- Native programs (SDK 0.1): write tests in Rust on your PC (`x86_64-unknown-none`), run them in DerpOS and attach the report of `testreport` to an issue ([docs/sdk.md](docs/sdk.md))
- Linux programs: the programs of an installed Linux run with their own libraries (`linux ls`, `linux bash`, `linux python3`; Alpine and Debian tried in QEMU), and static programs run with `run`; threads (clone, futex), fork, execve, wait4, pipes, socket pairs, dup2 and signals; TCP and UDP sockets (also of 32-bit programs), loopback (127.0.0.1, ::1), named Unix sockets, `ip addr`, `ps`, `df` and background runs. See [docs/linux-programs.md](docs/linux-programs.md)
- 32-bit programs (Linux): i386 ELF programs, static or dynamically linked (glibc and musl, with the libraries of an
  installed Linux volume), run in compatibility mode, on page tables
  that hold nothing but their own memory: `int 0x80`, thread local storage, heap, mappings, files, time, threads, fork,
  execve, signals (also for CPU faults), epoll, eventfd, signalfd and timerfd. Not yet:
  the rest of 32-bit Windows programs (#235)
- 16-bit Windows programs (NE): small ones run, with windows, controls, menus and modal dialogs; real Windows 3.x programs likely need more (#95, #239, [docs](docs/windows-programs.md))
- Windows programs (64-bit; tests compare them with the same program on Windows): files and folders, memory, threads and thread local storage, events, semaphores, mutexes, waitable timers, one-time initialization, the thread pool, child processes and pipes, DLLs beside the program. The C runtimes are taken read-only from the installed Windows the program belongs to (no Microsoft file ships with DerpOS); `shlwapi.dll` is DerpOS's own. 32-bit: console programs, also compiler-built ones, with their DLLs and the installed C runtimes, and windows with menus, dialogs and controls (user32, gdi32), structured and C++ exceptions and child processes. Not yet: most programs with windows of their own, 3D games. See [docs/windows-programs.md](docs/windows-programs.md)
- CPU vector units: XSAVE, AVX and AVX-512 state are saved per thread (tested with AVX in QEMU)
- Sound (docs/sound.md): Intel HD Audio driver with a generic codec graph (output and input paths, headphone jacks), a kernel mixer (channels, rate conversion, class and master volumes); `sound`, `beep [hz] [ms]`, `play file.wav` (PCM, 8/16 bit), `volume`, `record file.wav [s]` (REC on the taskbar); a continuous non-blocking stream (`hda::stream_*`, ring buffer, `streamtone` tests it) for games
- Which devices work: [docs/supported-hardware.md](docs/supported-hardware.md)
- Network: drivers for the e1000 (82540EM/82545EM), the 82574L (e1000e), 82576 (igb) and the I225/I226 (igc, untested: QEMU has no model of it), received frames by MSI, the Realtek RTL8139, USB Ethernet adapters (CDC ECM) and virtio-net, ARP, IPv4, ICMP, UDP, TCP (up to 8 connections, sending with a window of up to 16 KiB, random initial sequence numbers), a DHCP
  client and a DNS resolver; `net`, `ping <name>`, `dns`, `dhcp`, `http <host[:port]> [path]`, `https <[name@]host[:port]> [path]`, `trust [file]`, `fetch <url> [file]`.
  In QEMU's user network this reaches the internet. https is TLS 1.3 with a checked certificate chain (112 built-in Mozilla roots, MPL 2.0) and needs RDRAND (QEMU: `-cpu max`)
- Disks with 4096-byte sectors: partitions and filesystems work through a 512-byte view
- User programs: more Linux system calls (brk, writev, fstat, uname, clock_gettime, getrandom,
  poll, ...), so that the start-up of a C library has what it asks for; a static Rust program with std and musl (`userland/linux/std/`) runs, lists directories and asks for file sizes
- ISO 9660 with Joliet long names (read only): CD and DVD images
- FAT12 and FAT16 (read only, short names): floppy images and old DOS disks, also without a partition table
- FAT32 and exFAT: files get the time of the battery clock (UTC)
- FAT32: long file names and mixed case when creating (checked with `fsck.fat` and mtools in CI)
- GUI start menu: the Start button (or the Win key, or Ctrl+Esc) lists Terminal, New terminal, File Explorer, Settings and Text editor; the power button opens Shell (back to the text console), Restart and Shut down (the mounted volume is written back first). Up, Down, Enter and Esc work in the menu, Esc closes only the menu
- GUI taskbar tray: date and time (the battery clock, UTC for now, updated every second; only the changed pixels are written to video memory) and a keyboard layout slot ("EN", fixed for now)
- GUI file explorer: a places sidebar lists every volume with its file system (FAT32, exFAT, ext4, NTFS, XFS, btrfs, HFS+, APFS, DerpFS), a click mounts it read-only and shows its files (name, type, size), Eject writes back and unmounts. Mounting read-write needs the tick box "Mount read-write", which counts for one mount only (same code as `mount -w`); New folder, Rename, Paste and Delete are greyed on a read-only volume. A locked LUKS or BitLocker volume asks for its passphrase (BitLocker: password, recovery password or the path of a startup key file .BEK) in a box (stars, wiped after the try, same check as `unlock`), then mounts the decrypted view; its right-click menu has Unlock... or Lock. Encrypted APFS volumes, ReFS, LVM and swap volumes are greyed out and refused with a message box, never mounted
- GUI context menu (right click in the explorer): on a file Run (ELF, EXE, `.ds`, which also run with a double click, in a terminal window; `.sh`, `.bat` and `.ps1` say that they cannot run yet) or Open first, then Edit, Rename, Delete (asks again) and Properties; on a folder Open, Rename, Delete, Properties; on empty space New file (opens in the editor) and New folder. On a read-only volume the changing entries are greyed ("(read-only)") and "Remount read-write..." offers write access after a confirmation, never silently
- GUI text editor: Save and Save As are always in the bar (Save As takes a name or a path, never replaces another file); on a read-only volume the status line says so and a Remount button (pressed twice) offers write access; closing with unsaved changes asks Save, Discard or Cancel; "Text editor" in the start menu opens an empty text that asks for a name on the first save
- GUI file browser: select, open, New folder, Rename, Copy, Paste, Delete (asks twice); needs a volume mounted read-write
- GUI terminal windows: each has its own shell, history (Up and Down), variables, Ctrl+C and mounted volume, so
  commands run side by side in several windows; a new window gets the explorer's volume read-only. See
  [docs/terminals.md](docs/terminals.md)
- Shell: `cp -r`, `mv` (also into folders), `rm -r`, `touch`, `wc`, `head`, `tail`
- Shell: pipes and redirection (`ls | grep txt`, `echo hi > a.txt`, `>>`), filters `grep`, `sort`, `uniq`, `rev`, `tee`
- Shell: variables (`set NAME=value`, `$NAME`, `$?`), arithmetic `$(( ))` and DerpScript with functions (`.ds` files, `ds file`, `source file`; `docs/derpscript.md`); autostart scripts `boot.ds`, `terminal.ds`, `gui.ds` on the boot partition (`docs/autostart.md`, `Autostart.Enabled`)
- GUI Settings app (start menu, or a click on the tray clock or layout slot): region and formats, keyboard layouts and order, date and time with a time zone map, clock display, display rotation, zoom and resolution (a resolution is tried at the next start and kept only on confirmation), sound (what the driver found, volumes, a test tone); every change is applied and saved at once, each page has "Reset to defaults" (`docs/settings-api.md`)
- Clock: date and time in the shell, time zones with daylight saving time, locale and format settings, keyboard layouts (`docs/settings-api.md`)
- Languages: English and German for day and month names (`date`, `cal`, taskbar clock) and the main desktop texts
  (start menu, window titles, Settings sidebar, the explorer with its menus and messages, editor buttons); `locale language de` or Settings > Region & Language
- Desktop themes: `classic` and `rat` (`rat` with its own wallpaper, colours (also in the built-in programs), start button and pointer with a curled tail), Settings > Display
  or `settings set Display.DesktopTheme rat`
- Shell: `find`, `du`, `stat`, `hexdump`, `cmp`
- Shell: programs in the background (`run file &`, `ps`, `kill n`)
- Shell: command history with the Up and Down keys (PS/2, USB and serial)
- Colors like on Linux: `ls` by kind, `grep` matches, the command line while typing (known and unknown commands,
  strings, variables, options), files highlighted by type (DerpScript, INI/`derpos.conf`, JSON, Rust, C/C++,
  Markdown, shell) in `cat`, `less`, `edit` and the desktop editor. Only on the screen, never in pipes or files;
  `Display.Colors`, `Display.ColorTheme` (default, high-contrast) and `NO_COLOR`. See [docs/highlight.md](docs/highlight.md)
- Virtual consoles: six text consoles (Alt+F1 to Alt+F6, also Ctrl+Alt+Fn, or `chvt <n>`). Each has its own shell,
  screen with scrollback (Shift+PgUp), history, variables, current folder, mounted volume, foreground program and
  login. `tty` and `who` show them. See [docs/consoles.md](docs/consoles.md)
- Terminal multiplexer `mux` (like tmux): splits a console into panes side by side or one above the other, each with
  its own shell and its own part of the screen (output is clipped to it), windows, zoom, a status line, Ctrl+B keys,
  detach and `mux attach` (programs keep running). See [docs/mux.md](docs/mux.md)
- Shell: Tab completion in text mode and in desktop terminals: the first Tab completes as far as all choices agree,
  the second lists them in columns and shows the line again. It completes command names (commands the session may
  not run are left out), file and folder names of the mounted volume (folders get `/`, names with spaces are quoted,
  without case on FAT, exFAT, NTFS, ISO 9660 and HFS+; hidden names only after a typed `.`), volumes after
  `mount`/`umount`/`unlock`/`lock`/`eject`/`mkfs`/`alias`/`bench disk` (ids and names), sub-commands of `tz`, `kbd`, `ntp`, `display`,
  `settings`, `locale`, `duress`, `user`, `timedatectl`, settings keys after `settings get|set` (`DateTime.Timezone`),
  zones after `tz set`, layouts after `kbd set`, `.ds` scripts after `ds` and `$VARIABLES`. One Tab reads at most
  one folder listing; at most 500 choices are shown (then "... and N more")
- All CPU cores are started (tested in QEMU with up to 8); preemptive kernel threads with
  sleep and guard-paged stacks. Desktop commands run on their own thread
- Unicode (UTF-8) console, desktop and serial line, including wide CJK characters;
  AltGr+E types the euro sign (no dead keys yet)
- PS/2 and USB keyboard (all layouts, key repeat with a set delay and rate, USB LEDs), PS/2 and USB mouse; USB hubs
  (also behind hubs) and hot plug of keyboards, mice and sticks ([docs/usb.md](docs/usb.md))
- A first desktop (`gui`): windows that move, resize at every edge and corner and have Windows-style minimise, maximise and close buttons, terminal, file browser, text editor (Save, Save As, Ctrl+S; start menu entry "Text editor"), Task Manager (Ctrl+Shift+Esc: processes with CPU, memory, threads and End task; graphs of every CPU, memory, disk and network over the last minute; [docs/taskmanager.md](docs/taskmanager.md)), right-click menu in the explorer, one shared scroll bar in all of them (dark track, arrow at each end, draggable thumb, click on the track pages, the mouse wheel scrolls the window under the pointer)
- SATA (AHCI), NVMe and USB mass storage (xHCI; UAS with several commands in flight where the device offers it)
- GPT and MBR partitions
- FAT32 read and write (new files need 8.3 names)
- DerpFS, the own filesystem (copy-on-write, checksummed), read and write, `mkfs`, `fsck`;
  holds the system volume DSystem (settings, accounts, drivers; [docs/install.md](docs/install.md));
  see [docs/derpfs.md](docs/derpfs.md)
- ext4 read and write (`mount <v> -w`; clean ext4 only, results checked with Linux
  `e2fsck`). Metadata goes through the volume's journal (jbd2, ordered mode): after a crash,
  Linux, `e2fsck` or the next `mount -w` in DerpOS replays it (DerpOS also replays a journal Linux left behind; a
  damaged one is refused, and nothing is replayed at the start or while a Linux
  is hibernated). Without a journal a crash needs `e2fsck`.
  New files also work in large
  (hash-indexed) directories, up to 8 MiB per directory.
- NTFS: reading, and overwriting existing files, also with a different size, growing takes free clusters (space is never freed), new files can be created
  (directory indexes grow, split and merge as needed, the MFT grows), files and empty folders can be deleted and
  renamed, and folders created (not on dirty or hibernated volumes; nothing is journaled, see docs/security.md); NTFS reading also checked with a USB stick written by
  Windows 10 (compressed files are refused)
- XFS (versions 4 and 5; with `mount -w` version 5 can be written: create, remove, rename, any size, through the log, [docs/volumes.md](docs/volumes.md#writing-xfs)), btrfs (one device, subvolumes, zlib, zstd and LZO compression; with `mount -w` files and folders can be
  created, removed, renamed and written, also in subvolumes with snapshots, [docs/volumes.md](docs/volumes.md#writing-btrfs)) and
  HFS+/HFSX (macOS Extended) can be read and, without a journal, written ([docs/volumes.md](docs/volumes.md#writing-hfs);
  CI checks what is written with `xfs_repair`, `btrfs check`, `fsck.hfsplus` and a Linux mount); all three are tested
  against images made by
  `mkfs.xfs`, `mkfs.btrfs` and `mkfs.hfsplus`. APFS (macOS) can be read, unencrypted volumes only ([docs/volumes.md](docs/volumes.md#reading-apfs)); ReFS is recognized and named only, its on-disk format has no public specification; LUKS and BitLocker (Windows 7 and later, To Go; password, 48-digit recovery password or startup key file .BEK via `unlock --key`; AES-XTS, AES-CBC, Elephant diffuser) can be unlocked, see [docs/security.md](docs/security.md)
- exFAT read and write; written volumes pass Linux `fsck.exfat` (512-byte sectors, 4 KiB
  clusters tested). Windows 10 reads files written by DerpOS (32 KiB clusters) with
  identical contents and its drive scan finds no errors

- Library: CRC32, CRC32C, SHA-256, SHA-512, HMAC-SHA256; DEFLATE/zlib/gzip
  decompression, LZ4 compression and decompression, AES, AES-XTS and AES-CCM, BLAKE2b, Argon2id/i/d; LUKS1, LUKS2 and BitLocker volumes can be
  unlocked (`unlock d0p1`, from the explorer with Unlock...) and written to after `mount d0p1 -w` or `unlock d0p1 -w`

### Shell commands
| Command | Purpose |
|---|---|
| `help`, `clear`, `echo` | basics |
| `mem`, `memtest`, `uptime` | memory and time since boot |
| `date [-u] [+FORMAT]`, `date -s "YYYY-MM-DD HH:MM[:SS]"` | local date and time with zone (`Mon 07 Dec 2026 04:12:09 CET`), UTC, `%`-formats, set the clock |
| `tz`, `tz list [filter]`, `tz set <zone\|number>`, `tz dst on\|off`, `tz auto on\|off`, `tz rtc utc\|local`, `timedatectl` | time zone (compact built-in table of 80 zones with daylight saving rules), hardware clock mode |
| `locale`, `locale list`, `locale set <region>`, `locale format <category> <region>`, `locale hours 24\|12` | language, region and a region per format category |
| `cal [month [year]]` | a month as a calendar, with the day and month names of the language setting and the region's first weekday |
| `kbd`, `kbd list`, `kbd set <name>`, `kbd next`, `kbd enable\|disable <name>`, `kbd shortcut <name>` | keyboard layouts (19, dead keys, AltGr), switch with Alt+Shift or Super+Space |
| `settings`, `settings get [Category] [Key]`, `settings list`, `settings set <Category.Key> <value>`, `settings save\|load [file]`, `settings reset`, `settings path` | all settings, stored in `derpos.conf` (INI style) on the system volume DSystem, or on the boot partition of installs without one ([docs/install.md](docs/install.md)); no hand editing needed, but allowed |
| `ntp`, `ntp sync [server]`, `ntp auto on\|off`, `ntp server list\|add\|del\|set\|reset` | time from NTP servers; automatic after boot and hourly (default on) |
| `location update [zone,region,language,keyboard]` | take these from your public IP address (asks ip-info.com over HTTPS, only when you run it; also a Settings page) |
| `ds <file.ds> [args]`, `./name.ds`, `run name.ds`, `test`, `sleep` | DerpScript: scripts with variables, `if`, `repeat`, exit codes; see `docs/derpscript.md` |
| `lspci`, `lsusb`, `lsblk` | list hardware, disks and partitions (`lsblk`: id, size, type and name of every volume; the boot partition and the system volume DSystem are marked) |
| `alias`, `alias <volume> <name>`, `alias -d <name>` | names of your choice for volumes, shown instead of the label and accepted by every command that takes a volume; kept in `derpos.conf` by `settings save` under the GPT GUID or file system serial (see [docs/volumes.md](docs/volumes.md)) |
| `cpuinfo` | the processor, its instruction set extensions, the vector state saved for programs and what DerpOS uses |
| `display`, `display modes`, `display mode <W>x<H>` | screen driver, size and desktop frame cost; with virtio-gpu or standard VGA the sizes and a mode change at once |
| `input` | the input layer: where keys go, queues, dropped events, hooks (see [docs/input.md](docs/input.md)) |
| `chvt <1-6>`, `tty`, `who` | virtual consoles: switch (also Alt+F1 to Alt+F6), list them with their logins and programs, who is logged in where (see [docs/consoles.md](docs/consoles.md)) |
| `mux`, `mux attach`, `mux ls` | terminal multiplexer: panes and windows on a console; Ctrl+B then `%` or `"` split, arrows focus, `x` close, `z` zoom, `c` new window, `n`/`p` change, `d` detach (see [docs/mux.md](docs/mux.md)) |
| `mount <volume> [-w]`, `mount <volume> <path> [-w]`, `mount`, `umount [<volume>\|<path>]` | mount (read-only unless `-w`; the volume by id `d1p2`, alias or label, the boot partition also as `DBoot`, the system volume as `DSystem`); `settings set Storage.Mount "<volume> -w, <other>"` mounts a list at every start, the first current and the others in the background (`settings save` keeps it; [docs/volumes.md](docs/volumes.md)); `mount` lists what is mounted, `mount <held volume>` switches to it, `umount <volume>` unmounts one |
| `lsos` | list the installed operating systems (Windows, Linux) found on the volumes, with the volume each was found on |
| `eject <drive>` | unmount a volume of that drive and eject the disc (`d1` from `lsblk`, or a volume name; not the drive the system started from); a changed or removed disc is noticed within a second, its volumes are unmounted |
| `bench disk <dX> [MiB]`, `bench disk write [MiB]`, `bench disk read <file>` | disk throughput (reads only on the disk; writes go to a temporary file; a file read whole and in pieces) |
| `mkfs <volume> [--force]` | format a partition as DerpFS (destroys it; refused for the boot partition and DSystem) |
| `install --migrate [<volume>] [--yes]` | move an install that is all on the boot partition to the system volume DSystem; without `--yes` only the plan ([docs/install.md](docs/install.md#moving-an-older-install)) |
| `fsck <volume>` | check a whole DerpFS volume read-only (every tree node, key order, extents, bitmap); it must not be mounted |
| `scrub <volume>` | erase the free space of a DerpFS volume with zeros: old copies of rewritten or removed files (copy-on-write) are gone, the files stay; it must not be mounted ([docs/derpfs.md](docs/derpfs.md#secure-delete)) |
| `ls`, `cd`, `pwd`, `cat`, `sum` | browse and read; `ls`, `cat` and `grep` color their output on the screen (never in pipes or files), see [docs/highlight.md](docs/highlight.md) |
| `edit <file>`, `less <file>`, `more <file>` | text mode editor (arrows, Home/End/PgUp/PgDn, Ctrl+S save, Ctrl+O save as, Ctrl+W search, Ctrl+G keys, Ctrl+X exit with a question about unsaved changes; 1 MiB limit; no write on a read-only volume, hint `mount <v> -w`; not-text files view only) and pagers (Space/b, arrows, `/` search, `q`; also after a pipe: `ls \| less`); not in desktop terminals, see `docs/edit.md` |
| `write [-a] [-x] [-o <offset> [-i]] <file> <data>`, `cut <file> <offset> <length>` | `-o` overwrites from a byte offset (a gap behind the end is zero-filled), `-o -i` inserts there and moves the rest back, `cut` removes a range and closes the gap (`-a` and `-o` exclude each other; insert and cut work in 64 KiB blocks, are not atomic: a crash in the middle leaves the file half moved; `poke` and `truncate` stay). Write bytes to a file, no newline is added; `-a` appends (creates the file if missing), `-x` takes the data as hex digits (pairs, spaces allowed); in text the escapes `\n` `\r` `\t` `\\` and `\xHH` count, any other backslash stays |
| `cp`, `mkdir`, `rm` | change files; on the volume the system started from, EFI programs (`EFI/BOOT/BOOTX64.EFI`), `/EFI` and the removal of `derpos.conf`/`derpos.users` need `-f` (`rm -f`, `cp -f`, `mv -f`, `write -f`; see [docs/volumes.md](docs/volumes.md)) |
| `crc32`, `sha256`, `sha512 <file>` | checksums and hashes of a file |
| `selftest` | known-answer tests of the checksum and compression code |
| `gui` | start the desktop (Ctrl+Alt+Q returns to text mode; Esc belongs to the program in the window; the start menu's power button, entry Shell, does too). `gui trace` also reports menus, mounts, messages and the clock on the serial port, for the tests |
| `cpus`, `threadtest`, `sleeptest`, `schedbench` | CPU cores and stolen threads; run threads on all of them; check sleeps finer than 10 ms; scheduler speed (yields, wake-up round trips per second) |
| `top [-n frames] [-d seconds] [-s cpu\|time\|state]` | live screen (htop-like): load bar per CPU, memory, uptime, threads with state, level, CPU % of the last interval and CPU time, programs in the background; `q` or Ctrl+C ends, `s` changes the sorting; `top -n 1` prints one frame and ends |
| `run [--as <user>] [--listen] <file> [args]` | start a Linux (ELF) or Windows (PE `.exe`, small kernel32 subset; its DLLs are looked for beside it first) program from the mounted volume (`--as`: the Windows user folder it gets, docs/volumes.md) (`--listen`: a Linux or Windows program may accept connections from the network) (Ctrl+C stops it, exit code 130; Ctrl+Alt+Del stops it for sure; Ctrl+D ends its input; programs that switch the terminal to raw mode get every key at once, Esc as byte 0x1B; Linux programs can read key and mouse events from `/dev/input/event0` and `event1`, Windows programs console input records with `ReadConsoleInputW`, see [docs/input.md](docs/input.md)) |
| `guest [-m MiB] [-p processors] [-t seconds] [-c "args"] [-d disk] [-g] [-n] [-o system \| <bzImage> [initrd] \| -f <OVMF>]` | boot the installed Linux, a given 64-bit kernel or UEFI firmware in a virtual machine with a serial console and disks that are never written, Ctrl+] stops it (AMD-V or VT-x; `docs/guest.md`) |
| `native <program> [args]`, `testreport [-o <file>] <program\|folder>...` | native DerpOS programs built with the SDK; `testreport` runs tests and writes a report without private data for an issue ([docs/sdk.md](docs/sdk.md)) |
| `linux [-s <volume>] [--listen] <program> [args]` | start a program of an installed Linux with its libraries; `linux -l [part]` lists them ([docs/linux-programs.md](docs/linux-programs.md)) |
| `limits [check \| program <MiB>\|all\|default]` | the bounds that come from this machine's RAM and devices, and the grant of memory per program ([docs/limits.md](docs/limits.md)) |
| `dos [-n [--listen]] [-e NAME=value] [-a <floppy>] [-d <cd>] <program> [args]` (a `.com`, `.exe` or batch file `.bat`/`.cmd`, whose programs run by kind) | run a DOS program in a real mode guest (`-a`: a floppy image or volume as drive A:; `-n`: network through a packet driver, `--listen`: other machines may connect to it) (AMD-V or VT-x, console programs so far; `docs/dos.md`) |
| `acpi`, `poweroff-acpi` | show ACPI tables and CPUs; power off through ACPI |
| `secureboot` | show the firmware's Secure Boot state |
| `firmware [list \| get <name> [folder] \| licence <name> \| remove <name>]` | device firmware on request from linux-firmware, after you accept its licence (`docs/linux-drivers.md`) |
| `int3`, `crash` | test exception handling |
| `user add\|list\|del`, `passwd`, `login <name>`, `logout`, `whoami` | optional DerpOS login, off until the first account exists |
| `duress`, `duress set`, `duress off` | opt-in duress PIN and password (off by default): typed at any credential prompt they wipe DerpOS's accounts, settings and unlocked keys, never user disks ([docs/security.md](docs/security.md)) |
| `reboot`, `shutdown` | power |

## Doom

id Software's released Doom runs on DerpOS as a program you build yourself; bring your own game data. See
[userland/doom/README.md](userland/doom/README.md).

**Trying it on a real PC:** build with `cargo build --release --features readonly` (in `kernel`). That build does not set the hardware clock and writes to no disk, except into a `log.bin` (256 KiB, made beforehand) on the FAT32 stick it starts from, next to `kernel/stick/autorun.txt`.

## Limitations
- Programs get line input from the keyboard (not inside the desktop); files are loaded or
  replaced as a whole (up to 16 MiB); dynamically linked binaries run only if
  their libraries are found by musl's `ld.so` (`/lib`, `/usr/lib`; `mmap` copies file contents, nothing is shared or written back); one built-in command at a time (programs started with `run` in the desktop run side by side), and it cannot
  be cancelled; the file browser ignores input while it runs
- USB: no isochronous devices (audio, video), no hub status-change endpoint (hub ports are read once a second); a
  pulled USB stick is shown as removed and a volume mounted from it is unmounted (unwritten data is lost)
- One mounted volume at a time; disks with 4 KiB sectors show no partitions
- The kernel occupies the low addresses of every address space; ACPI tables are read (no AML), so PCI
  pin interrupts (INTx) are not routed: the e1000 is polled every tick; the other devices use MSI/MSI-X
- With Secure Boot on, a signed build and an enrolled key (or shim with MOK) are needed;
  not yet tried on a real PC

## Testing
    derptool regress [build dir] [work dir] [linuxwin.img]   (defaults: build-rs, .regress/<branch>; - keeps a default)

Boots headless in QEMU and checks the shell, timer, selftest, DerpFS and FAT32 on AHCI, NVMe and
USB. The optional image is a disk with an NTFS and an ext4 partition created by
real Windows/Linux tools; it is not part of the repository.

Secure Boot has its own test, `derptool sbtest`; see
[docs/secureboot.md](docs/secureboot.md).

## Linux drivers
Being built: drivers compiled by Linux's own build system and loaded unchanged, see
[docs/linux-drivers.md](docs/linux-drivers.md).

## License
DerpOS is free software under the GNU General Public License, version 2 or (at your
option) any later version, see [LICENSE](LICENSE) and [NOTICE](NOTICE). Copyright (C) 2026 Tobias Lenz. The font
data has its own license, see below.

## Font
The console and desktop use GNU Unifont 18.0.02 (Basic Multilingual Plane) under the SIL
Open Font License 1.1, see `kernel/src/unifont-LICENSE.txt`. `kernel/src/unifont.bin` is
generated with `derptool mkunifont`.

## Continuous integration

GitHub Actions builds the Rust kernel and runs `tools/macref/` on a real x86-64 macOS
runner, to record how macOS behaves for later interop work. It does not boot DerpOS and
does not replace the QEMU tests.
