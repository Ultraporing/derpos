//! The result as text: first how many programs are affected, then what is missing, most wanted first.

use super::classify::Kind;
use super::scan::{Program, Scan};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

/// Lines per list.
const TOP: usize = 60;

const KINDS: [(Kind, &str); 5] = [
    (Kind::Core, "Windows functions DerpOS has to implement"),
    (Kind::Runtime, "C/C++ runtime functions (a natively loaded runtime DLL would cover them)"),
    (Kind::Ordinal, "imports by ordinal (the loader cannot resolve them)"),
    (Kind::System, "functions of other DLLs of Windows"),
    (Kind::Absent, "DLLs or their exports found neither beside the program nor in Windows"),
];

/// How often each name occurs, most often first.
fn ranked<'a>(names: impl Iterator<Item = &'a str>) -> Vec<(usize, &'a str)> {
    let mut counts = BTreeMap::new();
    for name in names {
        *counts.entry(name).or_insert(0) += 1;
    }
    let mut list: Vec<(usize, &str)> = counts.into_iter().map(|(name, n)| (n, name)).collect();
    list.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
    list
}

fn only(program: &Program, kind: Kind) -> bool {
    !program.missing.is_empty() && program.missing.iter().all(|(k, _)| *k == kind)
}

pub fn summary(scan: &Scan) -> String {
    let mut text = String::new();
    let programs = &scan.programs;
    let accepted: Vec<&Program> = programs.iter().filter(|p| p.rejected.is_none()).collect();
    let _ = writeln!(text, "programs: {}\n\nrefused by the loader:", programs.len());
    for (n, reason) in ranked(programs.iter().filter_map(|p| p.rejected.as_deref())) {
        let _ = writeln!(text, "{n:5}  {reason}");
    }
    let complete = accepted.iter().filter(|p| p.missing.is_empty()).count();
    let runtime = accepted.iter().filter(|p| only(p, Kind::Runtime)).count();
    let core = accepted.iter().filter(|p| only(p, Kind::Core)).count();
    let _ = writeln!(text, "\naccepted by the loader: {}", accepted.len());
    let _ = writeln!(text, "{complete:5}  nothing missing");
    let _ = writeln!(text, "{runtime:5}  only the C/C++ runtime missing");
    let _ = writeln!(text, "{core:5}  only Windows functions of DerpOS missing");
    let _ = writeln!(text, "\ncomplete with the runtime DLLs and the N most wanted Windows functions:");
    for n in [100, 250, 500, 1000, usize::MAX] {
        let what = if n == usize::MAX { String::from("all") } else { n.to_string() };
        let _ = writeln!(text, "{:5}  with {what}", coverage(scan, n));
    }
    for (kind, title) in KINDS {
        let wanted = programs.iter().flat_map(|p| &p.missing).filter(|(k, _)| *k == kind);
        let list = ranked(wanted.map(|(_, what)| what.as_str()));
        if list.is_empty() {
            continue;
        }
        let _ = writeln!(text, "\n{title}: {} (number of programs)", list.len());
        for (n, what) in list.iter().take(TOP) {
            let _ = writeln!(text, "{n:5}  {what}");
        }
    }
    text
}

/// One block per program, for the report file.
pub fn details(scan: &Scan) -> String {
    let mut text = String::new();
    for program in &scan.programs {
        let _ = writeln!(text, "\n{}", program.path.display());
        if let Some(reason) = &program.rejected {
            let _ = writeln!(text, "  refused: {reason}");
        }
        for (_, what) in &program.missing {
            let _ = writeln!(text, "  {what}");
        }
    }
    text
}

/// Programs that would have everything if DerpOS had the `functions` most wanted Windows functions and loaded the
/// runtime DLLs.
pub fn coverage(scan: &Scan, functions: usize) -> usize {
    let core = scan.programs.iter().flat_map(|p| &p.missing).filter(|(k, _)| *k == Kind::Core);
    let wanted: BTreeSet<&str> =
        ranked(core.map(|(_, what)| what.as_str())).into_iter().take(functions).map(|(_, what)| what).collect();
    let covered = |(kind, what): &(Kind, String)| match kind {
        Kind::Runtime => true,
        Kind::Core => wanted.contains(what.as_str()),
        _ => false,
    };
    scan.programs.iter().filter(|p| p.rejected.is_none() && p.missing.iter().all(covered)).count()
}
