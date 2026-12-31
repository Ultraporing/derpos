---
name: run-derpos
description: Build, run, boot, drive, test and screenshot DerpOS (the Rust UEFI kernel) in headless QEMU.
---

DerpOS is a UEFI kernel; it only runs in a machine. `derptool drive` (`tools/derptool/src/driver.rs`) boots it headless in QEMU and types commands over the serial port, sends
keys and mouse movement through the QEMU monitor and saves PNG screenshots.
Paths below are relative to the repository root.

## Prerequisites (Windows, as verified)
rustup with `rustup target add x86_64-unknown-uefi x86_64-pc-windows-msvc i686-pc-windows-msvc`, QEMU in `F:\qemu`
(override with the `QEMU`, `OVMF_CODE`, `OVMF_VARS` variables). CI runs the same
driver on Ubuntu with the `qemu-system-x86` and `ovmf` packages.

## Build (Git Bash)
    cmd //c '.\build.bat'

## Run and drive
    cargo build --release --manifest-path tools/derptool/Cargo.toml
    tools/derptool/target/release/derptool drive --work <empty dir> \
      'cmd:cpus' 'cmd:mount d0p1' 'cmd:ls' 'shot:terminal' 'type:gui' 'shot:desktop' 'key:ctrl-alt-q' 'cmd:echo done'

Screenshots land in `<dir>` (or `--shots`). `--disk <raw image>` attaches a copy of
your own disk; the default one has a FAT32 and an empty Linux partition. All
steps are listed at the top of `driver.rs`. Look at the screenshots you take.

## Tests
    tools/derptool/target/release/derptool regress - - [linuxwin.img]   # parallel groups; --list, --only <group>, --jobs N

## Gotchas
- `mouse_move` is relative and the pointer starts in the middle of the screen;
  `move:x,y` accounts for that.
- Terminal commands inside the desktop are sent with `type:`: their prompt
  appears when they finish.
- New FAT32 files need 8.3 names (`mkdir Dokumente` fails).
- Runs in parallel need no `--port`: derptool listens on free ports of its own and QEMU connects to them.
- Wait for a line of `gui trace` (`expect:`, `new:`) instead of a fixed `wait:` before keys, clicks or typing.
- QEMU ignores memory caching types: caching mistakes do not show up here.
- QEMU's TCG has no Intel VT-x: test it in Bochs with `derptool bochs` and regress group `vtx` (`BOCHS_DIR`,
  docs/guest.md). Never start Bochs by hand: its warnings open dialogs even without a window.
- A start without a shell prompt leaves `<dir>/boot-failure.txt` (registers, devices, serial log). One in which the
  firmware never started the boot image is tried once more, with a warning.
- A start silent for 15 s gets `info registers -a` (this has made a stuck KVM machine go on): the warnings name the
  processors at that moment and when each start stage was reached.
