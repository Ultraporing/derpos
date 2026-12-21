# Debugging the kernel with LLDB

DerpOS runs under QEMU with a gdbstub; LLDB attaches to it and uses the symbols of `derpos.pdb`, which the linker
writes beside `derpos.efi` (`kernel/target/x86_64-unknown-uefi/release/`). The symbols are not part of the image:
`BOOTX64.EFI` is the same with and without them.

## Quick start

    cargo build --release --manifest-path tools/derptool/Cargo.toml
    cd kernel && .\build.bat && cd ..
    tools/derptool/target/release/derptool debug
    lldb -s .scratch/debug/derpos.lldb

`derptool debug` boots the kernel (1 CPU, gdbstub on port 1234), reads the load address from the serial line
`Image base: 0x...` and writes `.scratch/debug/derpos.lldb`: it loads the image and the PDB, applies the slide
(load address minus the `ImageBase` of the PE header), attaches with `gdb-remote` and sets breakpoints on the panic
handler (`derpos::panic`, `rust_begin_unwind`). QEMU stays up for 30 minutes (`--minutes`) or until you stop the
tool. In LLDB: `process interrupt` stops the machine, `continue` resumes, `bt` shows the stack.

## Debugging the boot

UEFI picks the base address, which is usually the same for the same QEMU setup. Take it from a run of the tool
and start paused (`-S`):

    derptool debug --base 0x1d1ab000

Options: `--work`, `--gdb`, `--efi`, `--disk`, `--smp`, `--minutes`.

## Source lines

The PDB has function symbols. For source lines and local variables build with debug information; this changes the
PDB, not the loaded code:

    cd kernel && set CARGO_PROFILE_RELEASE_DEBUG=line-tables-only&& .\build.bat

(no space before `&&`). The release build and CI do not set it.

## Notes

- The load address is also the first line of the kernel's serial output, so it can be found in any log.
- LLDB reads the PDB with its native PDB support (Windows builds of LLDB); other builds may need the DWARF-less route
  of breakpoints by address from `derptool debug` output.
