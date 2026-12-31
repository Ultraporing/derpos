//! `native <program>`: starts a DerpOS native program only (docs/sdk.md). `testreport`: runs native test
//! programs and writes a report to attach to an issue. The report is made from an allow list: DerpOS version,
//! processor kind and count, memory size, and per program its file name (not the path), exit code and the
//! results it reported; nothing it printed, no user, volume, serial number or address. Nothing is sent.

use super::program::{run_program, serve_request};
use crate::files::Files;
use crate::{console, efi, fs, input, mem, println, process, script, task};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::x86_64::{__cpuid, __cpuid_count};
use core::fmt::Write;

/// The most programs of one report and the biggest one of them.
const PROGRAMS_MAX: usize = 32;
const SIZE_MAX: u64 = 16 << 20;
const NOT_NATIVE: &str = "not a DerpOS program (no DerpOS mark); programs of other systems run with `run` or `linux`";

/// The file, if it is a native program this DerpOS can run.
fn load(files: &mut Files, path: &str) -> Result<Vec<u8>, &'static str> {
    if files.stat(path)?.size > SIZE_MAX {
        return Err("the program is larger than 16 MiB");
    }
    let file = files.read(path)?;
    process::accept_native(process::native_mark(&file).ok_or(NOT_NATIVE)?)?;
    Ok(file)
}

/// `native <program> [arguments]`: `run` for a program that carries the DerpOS mark.
pub(super) fn run_native(args: &str, runtime: &efi::RuntimeServices, files: &mut Files) {
    let words = crate::pipe::words(args);
    let Some(path) = words.iter().find(|w| !w.starts_with("--") && w.as_str() != "&") else {
        println!("usage: native <program> [arguments]");
        script::fail();
        return;
    };
    match load(files, path) {
        Ok(_) => run_program(args, runtime, files),
        Err(e) => {
            println!("error: {path}: {e}");
            script::fail();
        }
    }
}

/// `testreport [-o <file>] <program or folder>...`
pub(super) fn testreport(args: &str, files: &mut Files) {
    let words = crate::pipe::words(args);
    let (output, targets) = match words.first().map(String::as_str) {
        Some("-o") if words.len() >= 2 => (words[1].as_str(), &words[2..]),
        _ => ("report.txt", &words[..]),
    };
    if targets.is_empty() {
        println!("usage: testreport [-o <file>] <program or folder>...   (writes report.txt; docs/sdk.md)");
        script::fail();
        return;
    }
    let programs = programs(files, targets);
    let mut report = head();
    let (mut passed, mut failed, mut broken) = (0, 0, 0);
    for path in &programs {
        let name = process::report_name(path.rsplit('/').next().unwrap_or(path).as_bytes());
        println!("testreport: running {path}");
        let mut checks = Vec::new();
        let outcome = load(files, path).map_err(String::from).and_then(|file| {
            let serve = |request| serve_request(files, request);
            // a desktop terminal collects the output too, but its keys reach the program (as with `run`)
            let keys = (!console::capturing() || console::in_terminal()).then_some(input::console_target());
            process::run_checked(&file, &[path.as_str()], serve, keys, &mut checks)
        });
        // every error here is one of the kernel's fixed texts: none of them holds a path or a name
        let result = match &outcome {
            Ok(code) => format!("exit code {code}"),
            Err(e) => format!("not run: {e}"),
        };
        println!("testreport: {name}: {result}");
        let _ = writeln!(report, "\nprogram {name}: {result}");
        for check in &checks {
            let _ = writeln!(report, "  {} {}", if check.passed { "ok  " } else { "FAIL" }, check.name);
        }
        let failures = checks.iter().filter(|c| !c.passed).count();
        passed += checks.len() - failures;
        failed += failures;
        // a program that did not end well without saying which check failed (a crash, a refusal)
        broken += usize::from(outcome != Ok(0) && failures == 0);
        if outcome == Ok(130) {
            break; // Ctrl+C ends the whole run
        }
    }
    if programs.is_empty() {
        println!("testreport: no DerpOS program found");
        script::fail();
        return;
    }
    let summary = format!("summary: {passed} passed, {failed} failed, {broken} programs broken");
    let _ = writeln!(report, "\n{summary}");
    println!("{summary}");
    match files.write(output, report.as_bytes()) {
        Ok(()) => println!("testreport: wrote {output}; read it, then attach it to an issue (nothing is sent)"),
        Err(e) => {
            println!("testreport: cannot write {output}: {e}");
            script::fail();
            return;
        }
    }
    if failed + broken > 0 {
        script::fail();
    }
}

/// The programs to run: those named, and the DerpOS programs (`*.elf`) of the folders named.
fn programs(files: &mut Files, targets: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    for target in targets {
        if !matches!(files.stat(target), Ok(fs::DirEntry { kind: fs::Kind::Directory, .. })) {
            found.push(target.clone()); // what is wrong with it goes into the report
            continue;
        }
        let mut names: Vec<String> = match files.list_dir(target) {
            Ok(entries) => entries
                .into_iter()
                .filter(|e| e.name.to_ascii_lowercase().ends_with(".elf") && e.size <= SIZE_MAX)
                .map(|e| e.name)
                .collect(),
            Err(e) => {
                println!("testreport: {target}: {e}");
                continue;
            }
        };
        names.sort();
        for name in names {
            let path = format!("{}/{name}", target.trim_end_matches('/'));
            if found.len() < PROGRAMS_MAX && files.read(&path).is_ok_and(|f| process::native_mark(&f).is_some()) {
                found.push(path);
            }
        }
    }
    found.truncate(PROGRAMS_MAX);
    found
}

/// What the report says about DerpOS and the machine.
fn head() -> String {
    let leaf0 = __cpuid(0);
    let vendor: Vec<u8> = [leaf0.ebx, leaf0.edx, leaf0.ecx].iter().flat_map(|r| r.to_le_bytes()).collect();
    let leaf1 = __cpuid(1);
    let extended = if leaf0.eax >= 7 { __cpuid_count(7, 0).ebx } else { 0 };
    let family = (leaf1.eax >> 8 & 15) + if leaf1.eax >> 8 & 15 == 15 { leaf1.eax >> 20 & 255 } else { 0 };
    let model = (leaf1.eax >> 4 & 15) | (leaf1.eax >> 12 & 0xF0);
    let features: Vec<&str> = [
        ("sse4.2", leaf1.ecx >> 20 & 1),
        ("avx", leaf1.ecx >> 28 & 1),
        ("avx2", extended >> 5 & 1),
        ("virtual-machine", leaf1.ecx >> 31),
    ]
    .iter()
    .filter(|(_, bit)| *bit != 0)
    .map(|(name, _)| *name)
    .collect();
    format!(
        "DerpOS test report 1\nderpos {} (native ABI {})\nprocessor {} family {family} model {model}, {} running\n\
         memory {} MiB\nfeatures {}\n",
        env!("CARGO_PKG_VERSION"),
        process::NATIVE_ABI,
        process::report_name(&vendor),
        task::cpus().len(),
        mem::stats().1 >> 20,
        features.join(" "),
    )
}
