# Native programs and test reports (SDK 0.1)

A native DerpOS program needs no Windows and no Linux on the machine. You write it on your PC in Rust, copy the one
file to a volume DerpOS reads, and run it. The most useful thing to write is a **test**: if it fails, `testreport`
makes a file you can attach to an issue.

## Quick start

1. Install Rust ([rustup](https://rustup.rs), 1.88 or newer) and the target (no custom toolchain, no extra linker):

       rustup target add x86_64-unknown-none

2. In a checkout of this repository, build the template test program:

       cd userland/derpos/template
       cargo build --release

   The program is `target/x86_64-unknown-none/release/derptest`.

3. Put it on a volume that DerpOS can mount, named for example `derptest.elf`: a USB stick (FAT32 names should be
   short, 8 characters and 3), or a partition of the machine that runs DerpOS. In QEMU:
   `derptool mkdisk tests.img DERPTEST.ELF=target/x86_64-unknown-none/release/derptest` makes such a disk
   (`derptool drive --disk tests.img`, see [CONTRIBUTING.md](../CONTRIBUTING.md)).

4. In DerpOS:

       mount d0p1 -w            (your volume; see `lsblk`)
       native derptest.elf      (run it)
       testreport derptest.elf  (run it and write report.txt)

## Your own test

Copy `userland/derpos/template` and change `src/main.rs`:

```rust
#![no_std]
#![no_main]

use derpos::{fs, test};

derpos::main!(main);

fn main() -> i32 {
    test::check("write-and-read", fs::write("a.tmp", b"hi").is_ok() && fs::read_all("a.tmp").is_ok_and(|d| d == b"hi"));
    let _ = fs::remove("a.tmp");
    test::finish() // exit code 1 if a check failed
}
```

A copy that lies elsewhere changes the path of `derpos` in `Cargo.toml`. There is no standard library; `alloc`
(`Vec`, `String`, `format!`, `Arc`) works. libderp (`userland/derpos/libderp`) has:

| Module | What it does |
| --- | --- |
| `println!`, `print!`, `eprintln!`, `io::read_line`, `args`, `exit` | terminal and command line |
| `fs` | `File` (open, create, read, write, seek), `read_all`, `write`, `remove`, `create_dir`, `rename` |
| `thread`, `sync` | `thread::spawn` and `join`, `Mutex`, `Arc` |
| `net` | TCP: `TcpListener`, `TcpStream` (127.0.0.1 stays in the program; serving the network needs `run --listen`) |
| `time` | `sleep_ms`, `uptime_ms` |
| `test` | `check(name, passed)` and `finish()` |
| `sys` | the raw system calls |

A written file is stored when it is closed. `main` returning, `exit` and a panic close what is still open; a program
that faults or is stopped (Ctrl+C, `kill`) loses what it had not closed. `File::close` says whether storing worked.

Windows, drawing and sound are not part of this version.

## testreport

    testreport [-o <file>] <program or folder>...

runs each program (of a folder: the `*.elf` files with the DerpOS mark, at most 32) and writes `report.txt` (or
`<file>`) into the current folder, so the volume has to be mounted with `-w`, or give `-o` a path on one that is.
Ctrl+C ends the run. Whatever is left out (more than 32 programs, a file over 16 MiB or unreadable, a folder that
cannot be listed, programs after Ctrl+C) and results beyond 256 of one program are counted in the report, and the run
fails. A program that did not start is numbered (`program #2`) instead of named. A report looks like this:

    DerpOS test report 1
    derpos 0.23.0 (native ABI 1)
    processor AuthenticAMD family 25 model 33, 4 running
    memory 1900 MiB
    features sse4.2 avx avx2 virtual-machine

    program derptest.elf: exit code 0
      ok   memory
      ok   files

    summary: 2 passed, 0 failed, 0 programs broken, 0 results dropped, 0 omissions

The report is built from an allow list. It holds what is shown above and nothing else: **no** user names, paths,
volume names, serial numbers or network addresses, and nothing your program prints. Two texts are yours: the program's
file name and the names of the checks (ASCII letters, digits, `_ - .` only, at most 48), so do not put private words
there. DerpOS **sends nothing**: read the file, then attach it yourself to a
[test report issue](https://github.com/Ultraporing/derpos/issues/new?template=test_report.yml).

## DerpOS Native ABI 1

For other languages and for reference.

- A program is a **static** x86-64 ELF (position independent, or linked between 2 MiB and 1 GiB), without an
  interpreter.
- It carries the **DerpOS mark**: an ELF note in a `PT_NOTE` segment with name `DerpOS`, type 1 and a 4 byte
  little-endian value, the ABI version (1). `derpos::main!` adds it.
- At the entry point the stack holds `argc`, the `argv` pointers, a null, the environment and the auxiliary vector.
- System calls use the `syscall` instruction with the x86-64 Linux numbers and arguments, for the calls DerpOS has:
  files, memory (`mmap`, `brk`), threads (`clone`, `futex`), sockets, time. DerpOS adds `0x44520001`:
  `report(name, length, passed)`, a test result for `testreport` (only for programs with the mark).
- `native <program>` and `testreport` start only programs with the mark. A program marked with a newer ABI version
  than the running DerpOS knows is refused with a message, by every way of starting it.

The mark says which ABI a program expects; it is not a signature and gives no extra rights or protection. A native
program can do what any program started with `run` can, so run only tests whose source you trust.
