# Debugging the kernel with LLDB

DerpOS runs under QEMU with a gdbstub; LLDB attaches to it and uses the symbols of `derpos.pdb`, which the linker
writes beside `derpos.efi` (`kernel/target/x86_64-unknown-uefi/release/`). The PDB is not part of the image.

## Quick start

Any LLDB for Windows with native PDB support will do; tested with LLDB 22.1 (the one that comes with the CodeLLDB
extension of VS Code, `lldb/bin/lldb.exe` in its folder).

    cargo build --release --manifest-path tools/derptool/Cargo.toml
    cd kernel && set CARGO_PROFILE_RELEASE_DEBUG=line-tables-only&& .\build.bat && cd ..
    tools\derptool\target\release\derptool debug
    lldb -s ".scratch/debug/derpos.lldb"          (in a second window)

The second line is for `cmd` (no space before `&&`). A normal build does not set the variable: its PDB has no function
names and no lines, so breakpoints by name and useful backtraces need this build (`derptool debug` says so). With
`set FAST=1&&` in front it builds without link time optimization: quicker, and fewer functions are inlined away.

`derptool debug` boots the kernel (1 CPU, gdbstub on port 1234), reads the load address from the serial line
`Image base: 0x...` and writes `.scratch/debug/derpos.lldb`: it loads the image and the PDB, applies the slide
(load address minus the `ImageBase` of the PE header, as an unsigned 64-bit number), attaches with `gdb-remote` and
sets a breakpoint on the panic handler (`derpos::panic`). QEMU stays up for 30 minutes (`--minutes`) or until you stop
the tool.

Lines typed into the window of `derptool debug` go to the DerpOS prompt, and its output appears there. The machine is
stopped after attaching, so `continue` in LLDB comes first. To look at a shell command:

    (lldb) breakpoint set --name derpos::shell::execute
    (lldb) continue
                                                  type `echo hi` in the other window
    (lldb) bt
      frame #5: derpos.efi`derpos::shell::execute at shell.rs:40
      frame #6: derpos.efi`derpos::shell::vt::interact at vt.rs:26
      ...
      frame #9: derpos.efi`efi_main at main.rs:185

`process interrupt` stops the machine, `continue` resumes, `thread step-over` and `thread step-in` step by source
lines, `frame select N` shows the source of a frame, `thread list` shows the CPUs (with `--smp 2` or more).

## Debugging the boot

UEFI picks the base address, which is usually the same for the same QEMU setup. Take it from a run of the tool
and start paused (`-S`). The kernel is entered at its load address and then moves itself into the upper half
(`higher.rs`): the `Image base:` line shows `0xffffff0000000000` plus the load address, and `--base` takes the load
address alone:

    derptool debug --base 0x1d1ab000

Then `breakpoint set --name efi_main` and `continue` stop at the kernel's entry. The address changes when the size of
the kernel does; if the breakpoints are never reached, look at the `Image base:` line in the output again. For
breakpoints behind the move, load the slide anew once the line is out: `target modules load --file derpos.efi --slide
<Image base minus 0x140000000>`.

Options: `--work`, `--gdb`, `--efi`, `--disk`, `--smp`, `--minutes`.

## Notes

- Give full names (`derpos::shell::execute`, or only the last part) with `--name`; `--func-regex` finds nothing in a
  build with link time optimization. `breakpoint set --file shell.rs --line 194` works too. A function that is
  inlined everywhere has no address of its own.
- A breakpoint by name stops after the start of the function, often in a small inlined function of it (`bt` shows
  where); `--skip-prologue false` stops at its first instruction.
- LLDB has no plugin for Rust and says so: backtraces, lines and registers work, local variables do not (line tables
  do not have them).
- Frames without a name below `efi_main` belong to the firmware.
- The load address is also the first line of the kernel's serial output, so it can be found in any log.
