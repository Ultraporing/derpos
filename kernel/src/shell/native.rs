//! `native <program>`: starts a DerpOS native program only (docs/sdk.md). `testreport`: runs native test
//! programs and writes a report to attach to an issue. The report is made from an allow list: DerpOS version,
//! processor kind and count, memory size, and per program its file name (not the path), exit code and the
//! results it reported; nothing it printed, no user, volume, serial number or address. Nothing is sent.

use super::program::{options, serve_request, start};
use crate::files::Files;
use crate::{console, fs, input, mem, println, process, script, task};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::x86_64::{__cpuid, __cpuid_count};
use core::fmt::Write;

/// The most programs of one report and the biggest one of them.
const PROGRAMS_MAX: usize = 32;
const NOT_NATIVE: &str = "not a DerpOS program (no DerpOS mark); programs of other systems run with `run` or `linux`";

/// The file, if it is a native program this DerpOS can run.
fn load(files: &mut Files, path: &str) -> Result<Vec<u8>, &'static str> {
    if files.stat(path)?.size > crate::mem::file_limit() {
        return Err("the program is larger than a file that is read whole may be (`limits`)");
    }
    let file = files.read(path)?;
    process::accept_native(process::native_mark(&file).ok_or(NOT_NATIVE)?)?;
    Ok(file)
}

/// `native <program> [arguments]`: `run` for a program that carries the DerpOS mark. What was checked is what starts:
/// no dispatch by the file's name or first line in between.
pub(super) fn run_native(args: &str, files: &mut Files) {
    let all = crate::pipe::words(args);
    let options = options(&all);
    let Some(&path) = options.words.first() else {
        println!("usage: native [--listen] <program> [arguments]");
        script::fail();
        return;
    };
    match load(files, path) {
        Ok(file) => start(Some(file), options, files),
        Err(e) => {
            println!("error: {path}: {e}");
            script::fail();
        }
    }
}

/// The programs of one report, and what was left out: fixed texts, no names.
#[derive(Default)]
struct Selection {
    programs: Vec<String>,
    omitted: Vec<&'static str>,
}

impl Selection {
    fn add(&mut self, path: String) {
        if self.programs.len() < PROGRAMS_MAX {
            self.programs.push(path);
        } else {
            self.omitted.push("a program over the limit of 32");
        }
    }
}

/// `-o <file>` anywhere; the other words are the programs and folders.
fn arguments(words: &[String]) -> Option<(&str, Vec<&str>)> {
    let (mut output, mut targets) = (None, Vec::new());
    let mut words = words.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-o" if output.is_none() => output = Some(words.next()?.as_str()),
            "-o" => return None,
            target => targets.push(target),
        }
    }
    (!targets.is_empty()).then_some((output.unwrap_or("report.txt"), targets))
}

/// `testreport [-o <file>] <program or folder>...`
pub(super) fn testreport(args: &str, files: &mut Files) {
    let words = crate::pipe::words(args);
    let Some((output, targets)) = arguments(&words) else {
        println!("usage: testreport [-o <file>] <program or folder>...   (writes report.txt; docs/sdk.md)");
        script::fail();
        return;
    };
    let Selection { programs, mut omitted } = select(files, &targets);
    if programs.is_empty() && omitted.is_empty() {
        println!("testreport: no DerpOS program found");
        script::fail();
        return;
    }
    let mut report = head();
    let (mut passed, mut failed, mut broken, mut dropped) = (0, 0, 0, 0);
    for (index, path) in programs.iter().enumerate() {
        println!("testreport: running {path}");
        let mut results = process::Results::default();
        let outcome = load(files, path).map_err(String::from).and_then(|file| {
            let serve = |request| serve_request(files, request);
            // a desktop terminal collects the output too, but its keys reach the program (as with `run`)
            let keys = (!console::capturing() || console::in_terminal()).then_some(input::console_target());
            process::run_checked(&file, &[path.as_str()], serve, keys, &mut results)
        });
        // every error here is one of the kernel's fixed texts: none of them holds a path or a name. What did not load
        // is numbered: the word typed for it may be anything, also a path
        let (name, result) = match &outcome {
            Ok(code) => {
                let file = path.rsplit(['/', '\\']).next().unwrap_or("");
                (process::report_name(file.as_bytes()), format!("exit code {code}"))
            }
            Err(e) => (format!("#{}", index + 1), format!("not run: {e}")),
        };
        println!("testreport: {name}: {result}");
        let _ = writeln!(report, "\nprogram {name}: {result}");
        for check in &results.checks {
            let _ = writeln!(report, "  {} {}", if check.passed { "ok  " } else { "FAIL" }, check.name);
        }
        if results.dropped > 0 {
            let _ = writeln!(report, "  {} more results not recorded", results.dropped);
        }
        let failures = results.checks.iter().filter(|c| !c.passed).count();
        passed += results.checks.len() - failures;
        failed += failures;
        dropped += results.dropped;
        // a program that did not end well without saying which check failed (a crash, a refusal)
        broken += usize::from(outcome != Ok(0) && failures == 0);
        if outcome == Ok(130) {
            // Ctrl+C ends the whole run
            omitted.push("the run was ended with Ctrl+C");
            omitted.extend(programs[index + 1..].iter().map(|_| "a program not run after Ctrl+C"));
            break;
        }
    }
    let mut reasons = omitted.clone();
    reasons.sort_unstable();
    reasons.dedup();
    for reason in reasons {
        let line = format!("omitted: {} x {reason}", omitted.iter().filter(|&&o| o == reason).count());
        println!("testreport: {line}");
        let _ = writeln!(report, "\n{line}");
    }
    let summary = format!(
        "summary: {passed} passed, {failed} failed, {broken} programs broken, {dropped} results dropped, {} omissions",
        omitted.len()
    );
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
    if failed + broken + dropped + omitted.len() > 0 {
        script::fail();
    }
}

/// The programs to run: those named, and the DerpOS programs (`*.elf`) of the folders named.
fn select(files: &mut Files, targets: &[&str]) -> Selection {
    let mut selection = Selection::default();
    for &target in targets {
        if !matches!(files.stat(target), Ok(fs::DirEntry { kind: fs::Kind::Directory, .. })) {
            selection.add(String::from(target)); // what is wrong with it goes into the report
            continue;
        }
        let mut entries = match files.list_dir(target) {
            Ok(entries) => entries,
            Err(e) => {
                println!("testreport: {target}: {e}");
                selection.omitted.push("a folder that cannot be listed");
                continue;
            }
        };
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        for entry in entries.iter().filter(|e| e.name.to_ascii_lowercase().ends_with(".elf")) {
            let path = format!("{}/{}", target.trim_end_matches('/'), entry.name);
            if entry.size > crate::mem::file_limit() {
                selection.omitted.push("a file larger than is read whole");
                continue;
            }
            match files.read(&path) {
                Ok(file) if process::native_mark(&file).is_some() => selection.add(path),
                Ok(_) => {} // a program of another system
                Err(_) => selection.omitted.push("a file that cannot be read"),
            }
        }
    }
    selection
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
