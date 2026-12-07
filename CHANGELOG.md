# Changelog

## Unreleased
- Input layer (`kernel/src/input/`, docs/input.md): every key press and release and every pointer report of the PS/2, USB and serial drivers is one `Event` (scancode or HID usage, translated key, modifiers, repeat) in bounded queues (oldest dropped and counted). Kernel hooks (like `WH_KEYBOARD_LL`) see each event first and may consume it; per-target queues (console, desktop, one per program in a terminal window) get the keys by focus. New keys: Insert, Page Up/Down, F1 to F12 (PS/2, USB, serial xterm sequences), USB Ctrl+letter and cursor keys. Shell command `input` shows the state.
- Ctrl+C stops the program in the foreground (SIGINT to every process of it: a handler runs, else it ends with exit code 130); at the prompt it gives up the line. Esc no longer kills anything: it reaches the program as byte 0x1B. A program that clears ICANON/ECHO/ISIG with ioctl TCGETS/TCSETS (VMIN 0 does not wait, FIONREAD) gets raw bytes at once, with xterm escape sequences for cursor and function keys; Windows programs: SetConsoleMode on standard input, `SetConsoleCtrlHandler(NULL, TRUE)` ignores Ctrl+C (handler functions are not called yet). A read interrupted by a handled signal returns EINTR. Ctrl+Alt+Del is the emergency stop: it ends the foreground program for good (exit code 130).
- Desktop: Esc no longer leaves it (it goes to the program in the window); Ctrl+Alt+Q does (or the menu entry Text mode). The keys of a terminal window with a program go straight to that program.
- Desktop: a Start button on the taskbar with a start menu (Terminal, New terminal, File Explorer; mouse hover, pressed states, Up/Down/Enter/Esc, opened with the Win key or Ctrl+Esc, which the PS/2 keyboard now reports as `text::MENU`) and a power button (flag and power icons drawn in the kernel) with Shell, Restart and Shut down; Restart and Shut down write the mounted file system back (`Files::unmount` syncs) and then run the shell's `reboot`/`shutdown` paths. Esc in the menu closes only the menu. Code in `gui/startmenu.rs` and `gui/actions.rs`
- Desktop: a tray at the right of the taskbar: layout slot (`tray::layout_code()`, "EN" until the keymap module is wired in; a click is reported, cycling comes later), date and a live clock (`tray::clock_text()`, the only function to change when `clock::local_time()` exists; it reads the RTC as UTC today). The desktop already redrew once a second and the canvas writes only the changed pixels, so the clock costs a few glyphs a second. `gui/tray.rs`
- Desktop: the file explorer has a places sidebar (`gui/places.rs`) with all volumes, file system and size, mounted marker, Eject, and a tick box "Mount read-write" (one mount only); mounting is read-only by default, goes through the new `Files::mount_volume` that the shell's `mount` uses too (`files/places.rs`), and a failure, an unsupported file system or an encrypted volume (BitLocker, LUKS, APFS, ReFS, LVM, swap: recognized by signature before any driver sees it, also in the shell's `mount` now) is shown in a message box (`gui/msgbox.rs`). Listings show a type column; New, Rename, Paste, Delete and drag and drop are greyed and refused on read-only mounts. The text viewer moved to `gui/viewer.rs`. The file window is wider and starts beside the terminal
- `gui trace`: the desktop writes status lines (`gui: start menu open: ...`, `gui: explorer mounted d0p1 FAT32 ro`, `gui: message ...`, `gui: clock HH:MM:SS date`) to the serial port; the regress groups gui-start, gui-explorer and gui-locked read them
- Faster decompressors in safe Rust without SIMD (`crypto/output.rs`: output buffer with zero slack, so words are copied past the end of a run or match without a room check per copy; short periods in 16-byte pieces). Each old decoder stays as `reference` (`lz4::reference`, `lzo::reference`, `inflate::reference`); the self test compares old and new on generated, damaged and truncated streams (`lzo::testgen` makes valid LZO streams, `inflate::encode` is a small deflate encoder with stored, fixed and dynamic blocks) and `bench algos decode` prints the ratio. Measured: inflate (zlib, gzip, btrfs zlib) libdeflate-style with combined lookup tables and a 64-bit refill 2.3x in QEMU, 2.9x on the host; LZO (btrfs lzo) 2.6x in QEMU, 3.4x on the host; LZ4 1.2x in QEMU, 2.2x on the host (the host runs the same code natively with the kernel's overflow checks; QEMU's software emulation charges per instruction, so memory-copy-bound code gains less there)

## 0.14.0
- Shell: `write [-a] [-x] <file> <data>` no longer adds a newline (use `\n`), so any bytes can be written. `-a` appends to the end of the file (creates it if missing, through `stat` and `write_at`), `-x` takes the data as hex digits (pairs, spaces allowed; odd length or a non-hex character is an error and nothing is written), and in text the escapes `\n`, `\r`, `\t`, `\\` and `\xHH` are interpreted (another backslash stays literal). The data is the rest of the line as typed. `-o N` writes from byte offset N (overwriting; a gap behind the end is zero-filled by the driver), `-o N -i` inserts at N and moves the rest back; `-a` with `-o` is an error. New `cut <file> <offset> <length>` removes a range and closes the gap (a range past the end is cut short, an offset past the end is an error). Insert and cut move the tail in 64 KiB blocks through `stat`/`read_at`/`write_at`/`set_len` (never the whole file in memory) and are not atomic: a crash in the middle leaves the file half moved. `poke` and `truncate` stay. Offsets and lengths of `write -o`, `cut` and `poke` are checked with clear messages (`offset must not be negative: -5`, `offset is not a number: abc`, `offset too large: ...`, `offset 120 is past the end of the file (size 100)` for `-i` and `cut`; overwriting behind the end is allowed and fills the gap with zeros); nothing is changed on an error, a missing argument shows the usage, `cut` with length 0 does nothing. Code in `kernel/src/files/write.rs` and `range.rs`; scripts and tests that relied on the newline now write `\n`
- CI: the job btrfs-hfs also writes to ext4 made by `mkfs.ext4` (1 KiB and 4 KiB blocks): DerpOS overwrites, shortens and lengthens files, creates, renames and removes files and directories (also in a hashed directory), `e2fsck -fn` must report the result clean and `derptool verify ext4-verify` compares the contents (`fixture ext4-write`, `fixtures/ext4.rs`).
- CI: the runners' KVM is used for QEMU (`derptool` adds `-accel kvm` when /dev/kvm is writable, `DERP_ACCEL=tcg` forces software emulation); on a PC without it nothing changes.
- CI: seven jobs (build, linux-core, ntfs-xfs, btrfs-hfs, busybox, windows-build, ntfs-chkdsk, macos-reference); `build` compiles derptool, the kernel and the guest programs once, checks formatting and the Linux runs of the test programs, and hands them to the other Linux jobs as one artifact (kept one day) so they no longer compile; each check keeps its own step; linux-core also waits for windows-build (the Windows test programs), ntfs-chkdsk only for ntfs-xfs (the NTFS image).
- `bench`: times shell commands (`bench [-n N] <command>`) and runs micro benchmarks of the algorithms (`bench list`, `bench algos [filter]`; CRC, hashes, AEAD, curves, compression, memory) in modular cases that are skipped when the CPU lacks a feature; one-off runs on a GitHub runner with KVM through `bench.yml` (manual only).
- Hardware first: new `hw/` module with CPUID dispatch. CRC32C uses the `crc32` instruction with three parallel streams (11.5 times the table code on a KVM runner); the software code stays as fallback and as the reference of the self test. `docs/performance-research.md` ranks the next candidates.
- Tools: all host tooling is Rust (`tools/derptool`, std only): drive, disk image makers, NTFS check, Secure Boot signing and test (own variable store editor), fuzz, Linux VM, `fmt`, `mbrwrap`, `fixture`/`verify`, `serve`, `varstore`; `regress` runs its groups in parallel (about 2 minutes instead of 6). No Python is left in the repository or in CI.
- Code style: `rustfmt.toml` and the clean-code rules in CONTRIBUTING.md; `derptool fmt [--check] [--staged] [--install-hook]`.
- NTFS and XFS work on ranges: `stat` reads no data, `read_at` touches only the clusters (NTFS: resident data, runs, holes; XFS: extents) it needs. On NTFS, `write_at` and `set_len` change a file in place: they overwrite inside the allocated clusters, extend the run list with new clusters from `$Bitmap` (zero-filled gap, sizes in record and directory index updated), turn a resident file that outgrows its record into a file of clusters, and shrink or extend resident files inside the record; compressed, encrypted and sparse-flagged files and files with holes are still refused. `tools/ntfs_check.py` also checks single files (sizes, run list against `$Bitmap`, content hash); `tools/regress.py` runs the scenarios on the Linux-made NTFS image. XFS keeps the whole-file fallback for writing
- ext4: positional I/O touches only the blocks involved (`ranges()` is true): `stat` reads the inode, `read_at` follows the extent tree (holes and unwritten extents read as zeros), `write_at` overwrites in place (read-modify-write for the partial first and last block only), fills holes and grows past the end with newly allocated blocks (gaps stay sparse), and `set_len` frees blocks and zeroes the tail of the last block when cutting. A write that changes nothing but the data skips the metadata commit. Block-mapped (pre-ext4) files are still refused for writing
- FAT32 and exFAT do range I/O natively (`stat`, `read_at`, `write_at`, `set_len`): only the clusters involved are read or written, a file grows by extending its chain (exFAT: contiguously if the clusters behind are free, otherwise it becomes a FAT chain; the gap is zero-filled, including the tail of the last cluster), shrinks by freeing the tail, and an overwrite inside the file touches no directory entry. The regress test checks both against a model, across cluster borders and after a remount (exFAT image built in `tools/regress.py`)
- Device interrupts: a vector table (`irq.rs`, vectors 0x40 to 0x7F), MSI and MSI-X in the PCI layer (capability search, table setup, pin interrupts turned off), and threads that wait for a device sleep until its handler wakes them instead of spinning (with a timeout as the fallback when a message is lost; before the scheduler runs, and with interrupts off, the wait still spins). NVMe completions (MSI-X, QEMU's `-device nvme`) and AHCI completions (MSI, one vector per controller, port status collected by the handler) work that way; the `irq` shell command shows the count per vector, and the regress test checks that the interrupts arrive. USB, virtio, PS/2, serial and HDA are still polled, there is no IOAPIC yet (MADT overrides are read but unused). `docs/hardware-reference.md` collects what QEMU emulates and what Linux does for each device, partly verified against the QEMU source
- NTFS: creating files and folders works in directories whose index is full. A full leaf block is split (the middle entry moves up into the parent, the upper half goes into a new INDX block), full parents split the same way, and a full root in the file record moves down into a block. New blocks come from the `$I30` bitmap; `$INDEX_ALLOCATION` and its bitmap are created (a folder that had only a root) or extended. `tools/ntfs_check.py` walks the B+trees (update sequences, VCNs, sort order by `$UpCase`, bitmaps, child pointers, names against the file records); CI runs it after creating 200 files in a folder and 80 in the volume's root. Deleting a file whose entry sits in an inner node of a grown index is still refused (leaf entries delete as before)
- Desktop: a click on the selected `.exe` or `.elf` file in the file browser runs it in the topmost terminal (as `run <path>`), so Windows and Linux programs start without typing
- Windows programs get check boxes (BUTTON with BS_CHECKBOX or BS_AUTOCHECKBOX: a click toggles, `WM_COMMAND` goes to the parent, `BM_GETCHECK`/`BM_SETCHECK` through `SendMessage`, `IsDlgButtonChecked`, `CheckDlgButton`). Radio buttons, list boxes and menus are still missing
- Windows programs get EDIT controls (one line): a click gives the focus, typed text and backspace edit it, the parent gets `EN_CHANGE` through `WM_COMMAND`, and `GetWindowText`/`GetWindowTextLength` read the text. Check boxes, list boxes and menus are still missing
- Windows programs get child controls: `CreateWindowEx` with the classes BUTTON and STATIC and a parent window makes a button or a text that the desktop draws; a click on a button reaches the parent as `WM_COMMAND` (`GetDlgItem`, `SetWindowText` on a control work). EDIT, check boxes, list boxes and menus are not there yet
- Windows programs can open windows on the desktop (`gui`, then `run winstd.exe gui`): `RegisterClassEx`, `CreateWindowEx`, the message loop (`GetMessage`, `PeekMessage`, `DispatchMessage`, `PostMessage`, `SendMessage`, timers), `DefWindowProc` and drawing through GDI (`BeginPaint`, `FillRect`, `Rectangle`, `LineTo`, `SetPixel`, `TextOut`, `DrawText`, brushes and pens, text and background colors). The window procedure of the program is called from the kernel on the program's own stack; the desktop shows each window, sends it mouse moves, clicks and keys (WM_MOUSEMOVE, WM_LBUTTONDOWN/UP, WM_KEYDOWN, WM_CHAR) and the close button as WM_CLOSE. Text uses the built-in 8x16 font, there are no child windows or controls, no menus, no fonts and no bitmaps yet. Outside the desktop `CreateWindowEx` fails
- XFS can be written (`mount -w`): an existing file is overwritten, shortened or lengthened as far as the blocks it already has reach (inode size, times and checksum are updated; extents shared by reflink and unwritten extents are refused). Creating files, growing past the allocated blocks and deleting are not there yet. CI checks the result with `xfs_repair` and by mounting it in Linux
- Files that a driver reads whole may be up to a quarter of the memory (32 to 512 MiB, was 32 MiB; 64 MiB for btrfs and HFS+): a real SYSTEM hive of 42 MiB reads, and its 974 service keys match Windows' own list
- Windows registry hives (SOFTWARE, SYSTEM, NTUSER.DAT of an installed Windows, or a key saved with `reg save`) are read: shell command `reg <hive> [key]`, and Windows programs get `RegOpenKeyEx`, `RegQueryValueEx`, `RegGetValue`, `RegEnumKeyEx`, `RegEnumValue` on top of them (HKEY_LOCAL_MACHINE\SOFTWARE is Windows/System32/config/SOFTWARE of the mounted volume, HKEY_CURRENT_USER is NTUSER.DAT in the root). Read only; the registry of a running DerpOS is the files, there is no writing
- The name DERP now has a meaning: Disk Exchange Runtime Platform (README)
- Windows programs with Rust's standard library and the MSVC runtime start: thread environment block (GS), thread local storage, `_initterm`, `memcpy` and friends as machine code in the program's window, about 120 kernel32/ntdll/CRT functions (heap, files by handle and by `NtReadFile`/`NtWriteFile`, wide strings, `GetProcAddress` that answers NULL for what is missing). CI builds the test programs on a Windows runner, runs them there as the reference and then on DerpOS. Windows threads work too: `CreateThread` (own stack, thread environment block and thread local storage), `WaitForSingleObject` on a thread, `WaitOnAddress`, SRW locks, condition variables and `Tls*`; threads and waits run without the process lock. The per-process page limit is 512 MiB now (was 64 MiB). DLLs load from files: `LoadLibrary`/`GetProcAddress` and imports of the program itself (exports read, base relocations, imports of the DLL resolved, nested DLLs; `DllMain` runs (before the program starts for DLLs it imports, before `LoadLibrary` returns for the others), forwarded exports are not followed). `strlen`, `strcmp` and `memchr` are machine code. user32 and the registry are not there
- First Windows programs: `run program.exe` loads a 64-bit PE executable (base relocations, imports) and runs it with a small part of kernel32 (`GetStdHandle`, `WriteFile`, `ReadFile`, `CreateFileA`, `CloseHandle`, `GetFileSize`, `GetCommandLineA`, `VirtualAlloc`, `HeapAlloc`, `ExitProcess`, ...). A function that is missing ends the program with its name. `user-win` holds a test program (no C runtime) that behaves the same on real Windows and on DerpOS
- Desktop: `run program args` in a terminal window runs on a thread of its own and reads that terminal's keys, so several terminals can each run a program (an interactive `sh`, a long `sleep`) while the others stay usable. Programs with `|`, `>` or `&` and all other commands still run one at a time. The title label shows `0.13` in full

## 0.13.0
- Linux programs can `unlink`, `rmdir`, `mkdir`, `rename`, `ftruncate`, `fsync` and open files read-write: busybox `mkdir`, `mv`, `cp`, `rm`, `rmdir`, `touch` and `sh` redirects work, and `bzip2` without `-k`
- Binary output of Linux programs survives pipes and `>` unchanged (bytes that are not text travel as private-use characters); programs can create (`O_CREAT`, `O_EXCL`), append to and truncate files; chmod, chown and utime calls are accepted. `bzip2 -k` works
- Linux programs can load shared libraries: `mmap` of files (private, also `MAP_FIXED`), `pread64`, `mprotect` for executable pages. Alpine's `bzip2` runs with `libbz2` loaded by musl's `ld.so` from `/lib`
- Dynamically linked Linux programs start: the loader maps the program and its interpreter (`ld-musl`, found by the path in the program or by its file name in the root), and the linker does the rest. Verified with Alpine's dynamic busybox
- `tools/mkdisk.py` writes long file names for extra files
- Symbolic links are followed (files and folders, relative and absolute, up to 16 levels) on ext4, XFS, btrfs and HFS+; `stat` follows them, `lstat` does not
- Linux programs get a synthetic `/proc` (`cpuinfo`, `meminfo`, `mounts`, `uptime`, `version`) and the `sysinfo` system call, so busybox `free`, `uptime` work
- A real Linux program runs: Alpine's static `busybox` (applets echo, uname, ls, cat, wc, sort, sha256sum, date, and an interactive `sh` with loops and arithmetic). CI downloads it and runs applets (`busybox` job). Applets that read `/proc` (ps, df, free) fail, and `sh` cannot start other applets by name yet
- Shell: 'single quotes' keep `$NAME`, `|` and `>` as text; `run` and `echo` understand both kinds of quotes
- Programs linked at a fixed address (ELF type EXEC, like most static Linux binaries) can run: the kernel keeps RAM from 2 MiB up to the first firmware-used 2 MiB slot out of its heap and maps the program's pages there in its own page tables (fork, threads, signals work); new `memmap` command shows the firmware memory map and whether this is possible. Dynamically linked programs still cannot run

## 0.12.0
- Desktop file browser: drag a file or folder onto a folder (or onto Up, for the parent) to move it; opening a selected row now happens when the button goes up
- Desktop: terminal windows can be resized by their corner; text wraps to the new width
- HFS+ and HFSX (macOS Extended) can be read: folders, files with many extents; no writing, no compressed (decmpfs) files, no hard links, no journal replay
- LZO1X decompression (new `crypto/lzo.rs`); btrfs files compressed with LZO can be read
- Desktop: what a background program prints (and its finish message) goes to the terminal window it was started in, not the one in use
- zstd decompression (new `crypto/zstd.rs`, checked against libzstd frames in `selftest`); btrfs files compressed with zstd can be read
- btrfs can be read: one device (single, DUP, RAID1), subvolumes as folders, plain, zlib and zstd compressed files; no writing, no log replay
- XFS (versions 4 and 5) can be read: short-form, block, leaf and node directories, local, extent and B+tree files; no writing, no log replay
- `lsblk` and `mount` name volumes DerpOS cannot read: BitLocker, LUKS, LVM, ReFS, APFS, Linux swap (from their signatures), so a failed mount says why
- Desktop: up to four terminal windows (menu: New terminal), each with its own line and history; one command runs at a time, what is typed meanwhile waits
- Desktop: programs in the background get their files while the desktop is idle (`run file &` in the desktop terminal)
- Programs in the background: `run file &`, `ps` (or `jobs`), `kill <number>`; their file requests are served while the shell waits at the prompt (not while a foreground program runs)
- Shell: `find`, `du`, `stat`, `hexdump`, `cmp`
- Shell: variables (`set NAME=value`, `unset`, `$NAME`, `${NAME}`) and scripts (`source file`, `#` comments, nesting limited to 8)
- Shell: pipes (`a | b`) and redirection (`>`, `>>`), double quotes protect `|` and `>`; filters `grep [-i -v -c]`, `sort [-r]`, `uniq`, `rev`, `wc`, `head`, `tail`, `cat`, `tee` also work on files. Error messages go into the pipe too (no separate stderr). `echo a|b` is now a pipe, quote it
- `fetch <url> [file]`: downloads over http or https into a file, follows redirects, handles chunked answers and checks the length; shared web code in `web.rs`

## 0.11.0
- Network: driver for virtio-net (modern PCI interface; QEMU `virtio-net-pci`, KVM, most clouds) next to the e1000; `net` shows which card is used
- Desktop: the file browser and editor windows can be resized by their bottom right corner; `driver.py` gets `down`/`up` steps for drags
- Desktop: the file browser can rename files and folders (Rename, type, Enter)
- Desktop: the text viewer is now an editor (cursor, typing, arrows, Home, End, Delete, mouse placement, Save button or Ctrl+S; files that are not plain UTF-8 stay read only; line endings and the final newline are kept)
- TCP: up to 8 connections at once (`net::Socket`); the network lock is held only while a packet is handled, not while waiting; `twoconn` tests it
- `https`: TLS 1.3 client (X25519, ChaCha20-Poly1305), certificate chain and host name checked against 112 built-in Mozilla roots (`tools/make-roots.py`, data under the MPL 2.0) plus `trust <file>`; works with GitHub, Wikipedia, Google; needs RDRAND (QEMU: `-cpu max`); random numbers now come from a ChaCha20 generator seeded by RDSEED/RDRAND
- X.509 certificates: parser, chain check up to trusted roots (RSA and ECDSA P-256/P-384, validity, CA flag, host names with wildcards); ECDSA P-384 and RSA-PSS with SHA-384; tested with OpenSSL-made chains
- Signature checks for TLS certificates: big integers, RSA (PKCS#1 v1.5 and PSS), ECDSA P-256, SHA-384, a DER reader; tested with OpenSSL signatures
- Crypto for TLS 1.3 (no https yet): HKDF, ChaCha20-Poly1305, X25519, checked with the RFC test vectors by `selftest`
- System calls return with sysret instead of iretq (not for frames of interrupts, threads started by fork, or odd return addresses)

## 0.10.0
- User mode: signals (sigaction, sigprocmask, kill, sigreturn, pause), handlers run on the program stack; a crashed or killed child is now counted by wait4; clock_nanosleep
- Waiting threads are woken at once (wait and wake, IPI for idle CPUs) instead of polling every 10 ms: opening and reading a file from a program takes 0.1 ms instead of 10 ms (QEMU)
- User mode: system calls ask the scheduler once instead of several times (getpid 1150 ns to 550 ns in QEMU); `musl.elf bench` measures them
- User mode: pipes (pipe, pipe2), dup, dup2, dup3, fcntl; output can be redirected, also over execve
- CPU: XSAVE with AVX (and AVX-512 state) for user programs, saved per thread; boot message shows the vector units
- User mode: fork, execve and wait4 (processes with their own memory); threads no longer wait for each other in futex, clock and sleep calls
- User mode: threads (clone with CLONE_THREAD), futex, gettid, set_tid_address, mprotect; Rust std threads, Mutex and channels work
- GUI terminal: command history with Up and Down (shared with text mode)

## 0.9.0
- Sound: Intel HD Audio driver, `sound`, `beep`, `play` (WAV)
- Shell: `date`
- FAT32 and exFAT: new and changed files carry the real time (clock.rs), not a fixed date
- Shell: no stray space in the text after a quoted file name
- FAT32: files and folders can be created with long names (VFAT), short aliases like NAME~1.TXT
- GUI file browser: New folder, Copy, Paste and Delete; a click selects, a click on the selected row opens
- Shell: cp -r, mv, rm -r, touch, wc, head, tail
- Shell: command history (Up and Down)
- User mode: directories can be opened and listed (getdents64), stat/lstat/access on paths

## 0.8.0
- User mode: a Rust std program built for musl runs (program headers in the auxiliary vector)
- User mode: brk, readv/writev, fstat, poll, uname, getcwd, time and random system calls, AT_RANDOM
- Disks with 4096-byte sectors: GPT and MBR read in native sectors, filesystems see 512-byte sectors
- Network: e1000 driver, ARP, IPv4, ICMP, UDP, TCP, DHCP, DNS; `net`, `ping`, `dns`, `dhcp`, `http`
- NTFS: folders can be created and deleted

## 0.7.0
- License: GPL-2.0-or-later
- Programs get keyboard input (line by line) and can seek in files
- NTFS: existing files can be overwritten, made larger or smaller, created and deleted, folders created and deleted

## 0.6.0
- User mode with own address spaces, `run`, first Linux system calls
- Programs can read and write files on the mounted volume

## 0.5.0 - 2026-12-06
- Unicode (UTF-8) everywhere with GNU Unifont; serial input and output are UTF-8
- Secure Boot: signing tool, SBAT section, `secureboot` command, QEMU test,
  [documentation](docs/secureboot.md)

## 0.4.0 - 2026-12-06
- All CPU cores, preemptive kernel threads; the desktop stays usable during commands
- Own page tables with explicit cache types, heap over all RAM, ACPI
- ext4: entries in hashed directories; block cache
- The C kernel is removed (tag `c-reference`)
- Continuous integration, including a macOS reference run

## 0.3.0 - 2026-12-05
- First milestone of the Rust kernel: UEFI boot, shell, SATA/NVMe/USB, FAT32,
  exFAT, ext4, NTFS (read), DerpFS, checksums and compression, first desktop
