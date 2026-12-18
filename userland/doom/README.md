# Doom on DerpOS

id Software's released source of Doom (`id/`, GPL-2, from https://github.com/id-Software/DOOM) built as a 64 bit
Windows program that runs on DerpOS. `port/` is the part written for DerpOS: window, keys, files and time over a few
Windows functions; `include/` are the C headers it needs. No Microsoft headers or libraries are used.

    set LLVM_BIN=<clang's bin folder>      (or have clang, llvm-dlltool and lld-link on the PATH)
    derptool doom                          (writes userland/doom/target/DOOM.EXE)

**Game data is not part of this repository.** Use your own `DOOM.WAD` / `DOOM2.WAD`, or the freely distributable
shareware `doom1.wad`. Put it beside `DOOM.EXE`. Ultimate Doom's `DOOM.WAD` must be named `DOOMU.WAD`.

    derptool mkdisk doom.img DOOM.EXE=userland/doom/target/DOOM.EXE DOOMU.WAD=<your DOOM.WAD>

Quickest in QEMU: `run-doom.bat <your DOOM.WAD>` builds everything and starts straight into the game.

By hand, in DerpOS: `gui`, then `mount <volume>` and `run doom.exe`. Keys: arrows, Ctrl fires, Space opens, Shift runs,
`,` and `.` strafe, Esc menu. The mouse turns and fires; the pointer stays in the window until the Windows key (start menu) or Alt+Tab
lets it out; a click into the window takes it back. Not yet: sound, saved games (the save code assumes 32 bit pointers).

Changes to id's files, all for 64 bit: the settings table holds pointers in `long long` (`m_misc.c`), arrays of
pointers are sized with `sizeof` (`r_data.c`, `p_setup.c`), the texture structure read from the WAD keeps its 4 byte
field (`r_data.c`), pointer alignment casts (`r_data.c`, `r_draw.c`), the zone aligns to 8 bytes (`z_zone.c`). Also, 1.9 demos are played (`g_game.c`).
The Linux platform files (`i_*.c`) are left out.
