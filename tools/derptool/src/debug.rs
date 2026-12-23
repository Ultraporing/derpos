//! `derptool debug`: starts the kernel in QEMU with the gdbstub open and writes an LLDB command file, so that the
//! kernel can be debugged with symbols (`lldb -s <work>/derpos.lldb`).
//!
//! UEFI loads the kernel at a base address that depends on firmware and memory layout. The kernel prints it on
//! the serial port (`Image base: 0x...`); the LLDB slide is that address minus the `ImageBase` of the PE header.
//! The symbols are the `derpos.pdb` that the linker writes beside `derpos.efi` (it is not part of the image).
//!
//! Without `--base` the machine runs until the shell prompt, the base is read from the serial log and QEMU keeps
//! running for the debugger to attach (and break in). With `--base 0x...` (a value from an earlier run, usually
//! the same for the same setup) QEMU starts paused (`-S`), for debugging the boot itself.
//!
//! What is typed into the tool goes to the DerpOS prompt, and the serial output is shown: that is how a breakpoint in
//! a shell command is reached.

use crate::driver::{Vm, VmConfig};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const USAGE: &str = "usage: derptool debug [--work <dir>] [--gdb <port, default 1234>] [--base <0xADDRESS>] \
[--efi <file>] [--disk <img>] [--smp <n, default 1>] [--minutes <how long QEMU stays, default 30>]";

/// The `ImageBase` of a PE32+ file.
fn preferred_base(efi: &[u8]) -> Option<u64> {
    let at = u32::from_le_bytes(efi.get(0x3c..0x40)?.try_into().ok()?) as usize;
    if efi.get(at..at + 4)? != b"PE\0\0" || efi.get(at + 24..at + 26)? != [0x0b, 0x02] {
        return None;
    }
    Some(u64::from_le_bytes(efi.get(at + 48..at + 56)?.try_into().ok()?))
}

/// Does the PDB name the kernel's functions? A build without debug information only has a few public symbols and what
/// the core library brings.
fn has_names(pdb: &[u8]) -> bool {
    let name = b"derpos::shell::"; // many functions: one of them is not cut by the end of a PDB page
    pdb.windows(name.len()).any(|w| w == name)
}

fn parse_hex(text: &str) -> Option<u64> {
    u64::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
}

/// The address after the last `Image base: ` line of the serial log.
fn base_from_log(log: &str) -> Option<u64> {
    let line = log.lines().rev().find_map(|l| l.trim().strip_prefix("Image base: "))?;
    parse_hex(line)
}

/// The commands for LLDB. Paths with quotes or line breaks are refused by the caller. LLDB takes the slide only as an
/// unsigned number: a kernel loaded below its preferred base has one that wraps around. The panic
/// handler has its name in the source: `rust_begin_unwind` is not found in a build with link time optimization.
fn lldb_script(efi: &Path, pdb: &Path, slide: u64, gdb: u16) -> String {
    format!(
        "# DerpOS kernel debugging, written by `derptool debug`. Start: lldb -s <this file>\n\
         target create \"{efi}\"\n\
         target symbols add \"{pdb}\"\n\
         target modules load --file {name} --slide {slide:#x}\n\
         gdb-remote 127.0.0.1:{gdb}\n\
         breakpoint set --name derpos::panic\n\
         # QEMU runs: `process interrupt` stops it; `continue` resumes. Before a first `continue` the machine is paused\n\
         # when started with --base.\n",
        name = efi.file_name().map_or_else(|| String::from("derpos.efi"), |n| n.to_string_lossy().into_owned()),
        efi = efi.display(),
        pdb = pdb.display(),
    )
}

pub fn run(args: &[String]) -> i32 {
    let mut cfg = VmConfig::new(".scratch/debug");
    cfg.smp = "1".into();
    let (mut gdb, mut base, mut minutes) = (1234u16, None, 30u64);
    let mut i = 0;
    while i < args.len() {
        let value = args.get(i + 1);
        let ok = match (args[i].as_str(), value) {
            ("--work", Some(v)) => {
                cfg.work = PathBuf::from(v);
                true
            }
            ("--gdb", Some(v)) => v.parse().map(|p| gdb = p).is_ok(),
            ("--base", Some(v)) => parse_hex(v).map(|b| base = Some(b)).is_some(),
            ("--efi", Some(v)) => {
                cfg.efi = PathBuf::from(v);
                true
            }
            ("--disk", Some(v)) => {
                cfg.disk = Some(PathBuf::from(v));
                true
            }
            ("--smp", Some(v)) => {
                cfg.smp = v.clone();
                true
            }
            ("--minutes", Some(v)) => v.parse().map(|m| minutes = m).is_ok(),
            _ => false,
        };
        if !ok {
            eprintln!("debug: bad argument {}\n{USAGE}", args[i]);
            return 2;
        }
        i += 2;
    }
    cfg.gdb = Some(gdb);
    let efi = std::path::absolute(&cfg.efi).unwrap_or_else(|_| cfg.efi.clone());
    let pdb = efi.with_extension("pdb");
    let preferred = match std::fs::read(&efi) {
        Ok(bytes) => preferred_base(&bytes),
        Err(e) => {
            eprintln!("debug: {}: {e} (build the kernel first)", efi.display());
            return 1;
        }
    };
    let Some(preferred) = preferred else {
        eprintln!("debug: {} is not a PE32+ image", efi.display());
        return 1;
    };
    if !pdb.exists() {
        eprintln!("debug: {} is missing: no symbols (the linker writes it beside the image)", pdb.display());
        return 1;
    }
    if std::fs::read(&pdb).is_ok_and(|data| !has_names(&data)) {
        eprintln!(
            "debug: {} has no function names, so breakpoints by name and source lines will not work;",
            pdb.display()
        );
        eprintln!("debug: build the kernel with CARGO_PROFILE_RELEASE_DEBUG=line-tables-only (docs/debugging.md)");
    }
    if [&efi, &pdb].iter().any(|p| p.to_string_lossy().contains(['"', '\n'])) {
        eprintln!("debug: quotes or line breaks in the paths are not supported");
        return 1;
    }

    let mut vm = if base.is_some() {
        cfg.qemu.push("-S".into()); // paused until the debugger says `continue`
        Vm::launch(&cfg)
    } else {
        Vm::start(&cfg)
    };
    let vm = match &mut vm {
        Ok(vm) => vm,
        Err(e) => {
            eprintln!("debug: {e}");
            return 1;
        }
    };
    let loaded = match base {
        Some(b) => b,
        None => match base_from_log(&vm.log_text()) {
            Some(b) => b,
            None => {
                eprintln!("debug: the kernel did not report its image base (a kernel without `Image base:`?)");
                return 1;
            }
        },
    };
    let slide = loaded.wrapping_sub(preferred);
    let script = cfg.work.join("derpos.lldb");
    if let Err(e) = std::fs::write(&script, lldb_script(&efi, &pdb, slide, gdb)) {
        eprintln!("debug: {}: {e}", script.display());
        return 1;
    }
    println!("image base {loaded:#x} (preferred {preferred:#x})");
    println!(
        "QEMU gdbstub on 127.0.0.1:{gdb}{}; stays up {minutes} minutes",
        if base.is_some() { ", paused" } else { "" }
    );
    // forward slashes work in every shell
    println!("lldb -s \"{}\"", script.display().to_string().replace('\\', "/"));
    println!("lines typed here go to the DerpOS prompt; Ctrl+C ends the machine");
    talk(vm, Instant::now() + Duration::from_secs(minutes.saturating_mul(60)));
    vm.kill();
    0
}

/// Shows the serial output and passes on what is typed, until `end` or until QEMU is gone.
fn talk(vm: &mut Vm, end: Instant) {
    let (sender, typed) = mpsc::channel();
    // reading the keyboard blocks: a thread of its own, which ends with the program (or at the end of the input)
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                return;
            }
        }
    });
    let mut shown = vm.log_len();
    while Instant::now() < end && vm.running() {
        while let Ok(line) = typed.try_recv() {
            vm.send(&line);
        }
        vm.drain();
        if vm.log_len() > shown {
            print!("{}", vm.log_from(shown));
            let _ = std::io::stdout().flush();
            shown = vm.log_len();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_and_script() {
        assert_eq!(base_from_log("x\r\nImage base: 0x1d1ab000\nDerpOS"), Some(0x1d1ab000));
        assert_eq!(base_from_log("nothing"), None);
        // loaded below the preferred base: LLDB refuses a negative slide
        let slide = 0x1d13b000u64.wrapping_sub(0x1_4000_0000);
        let s = lldb_script(Path::new("a.efi"), Path::new("a.pdb"), slide, 1234);
        assert!(s.contains("--slide 0xfffffffedd13b000\n") && s.contains("gdb-remote 127.0.0.1:1234\n"));
        assert!(has_names(b"..derpos::shell::execute\0") && !has_names(b"core::panicking::panic_fmt"));
    }
}
