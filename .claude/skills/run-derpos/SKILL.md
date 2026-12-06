---
name: run-derpos
description: Build, run, boot, drive, test and screenshot DerpOS (the Rust UEFI kernel) in headless QEMU.
---

DerpOS is a UEFI kernel; it only runs in a machine. `driver.py` (next to this
file) boots it headless in QEMU and types commands over the serial port, sends
keys and mouse movement through the QEMU monitor and saves PNG screenshots.
Paths below are relative to the repository root.

## Prerequisites (Windows, as verified)
rustup with `rustup target add x86_64-unknown-uefi`, Python 3, QEMU in `F:\qemu`
(override with the `QEMU`, `OVMF_CODE`, `OVMF_VARS` variables). CI runs the same
driver on Ubuntu with the `qemu-system-x86` and `ovmf` packages.

## Build (Git Bash)
    cmd //c '.\build.bat'

## Run and drive
    python -I .claude/skills/run-derpos/driver.py --work <empty dir> \
      'cmd:cpus' 'cmd:mount d0p1' 'cmd:ls' 'shot:terminal' 'type:gui' 'shot:desktop' 'key:esc' 'cmd:echo done'

Screenshots land in `<dir>` (or `--shots`). `--disk <raw image>` attaches a copy of
your own disk; the default one has a FAT32 and an empty Linux partition. All
steps are listed at the top of `driver.py`. Look at the screenshots you take.

## Tests
    python -I tools/regress.py - - [linuxwin.img]   # build-rs, .regress/<branch>, free ports

## Gotchas
- `mouse_move` is relative and the pointer starts in the middle of the screen;
  `move:x,y` accounts for that.
- Terminal commands inside the desktop are sent with `type:`: their prompt
  appears when they finish.
- New FAT32 files need 8.3 names (`mkdir Dokumente` fails).
- Use your own `--port` (and the next one) when several runs are in parallel.
- QEMU ignores memory caching types: caching mistakes do not show up here.
