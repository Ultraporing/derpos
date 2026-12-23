//! `derptool pescan [--out FILE] [--system32 DIR] FOLDER...`: which Windows programs in these folders would DerpOS
//! start, and what is missing for the others. It only reads; the result is about the user's own files, so it goes to
//! the screen or to a file of their choice and nowhere else.
//!
//! The header checks and the list of implemented functions are the kernel's own files.

#[path = "../../../../kernel/src/process/winapi/apimore.rs"]
mod apimore;
#[path = "../../../../kernel/src/process/winapi/apinames.rs"]
mod apinames;
mod classify;
mod image;
#[path = "../../../../kernel/src/process/winapi/modulenames.rs"]
mod modulenames;
// the fields only the kernel needs to map an image are not read here
#[allow(dead_code)]
#[path = "../../../../kernel/src/process/winapi/pecheck.rs"]
mod pecheck;
mod report;
mod scan;
#[cfg(test)]
mod testpe;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

pub fn run(args: &[String]) -> i32 {
    let (mut roots, mut out, mut system32) = (Vec::new(), None, PathBuf::from("C:/Windows/System32"));
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--out" => out = args.next().map(PathBuf::from),
            "--system32" => system32 = args.next().map(PathBuf::from).unwrap_or(system32),
            _ => roots.push(PathBuf::from(arg)),
        }
    }
    if roots.is_empty() {
        eprintln!("usage: derptool pescan [--out FILE] [--system32 DIR] FOLDER...");
        return 2;
    }
    if let Some(missing) = roots.iter().find(|r| !r.is_dir()) {
        eprintln!("pescan: no such folder: {}", missing.display());
        return 1;
    }
    let result = scan::scan(&roots, &|name| !name.contains(':') && system32.join(format!("{name}.dll")).is_file());
    let summary = report::summary(&result);
    print!("{summary}");
    if let Some(out) = out
        && let Err(e) = std::fs::write(&out, format!("{summary}{}", report::details(&result)))
    {
        eprintln!("pescan: {}: {e}", out.display());
        return 1;
    }
    0
}
