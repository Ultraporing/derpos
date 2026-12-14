//! Walking folders (read only) and judging every program with the DLLs beside it.

use super::classify::{Kind, Module, classify, stem};
use super::image;
use super::pecheck::{Header, parse};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Files above this are not read; no image the loader could take is that big.
const FILE_LIMIT: u64 = 1 << 30;
const DEPTH: u32 = 12;

pub struct Program {
    pub path: PathBuf,
    /// Why the loader would refuse the program itself.
    pub rejected: Option<String>,
    /// What is not there, sorted and without repeats: who would have to provide it, and `dll!function`.
    pub missing: Vec<(Kind, String)>,
}

pub struct Scan {
    pub programs: Vec<Program>,
}

/// Installers and crash reporters that come with games are not what the user starts.
fn helper(name: &str, folder: bool) -> bool {
    let name = name.to_ascii_lowercase();
    if folder {
        return name.contains("redist") || name == "directx";
    }
    ["unins", "vc_redist", "vcredist", "dxsetup", "crashpad", "unitycrash", "crashreport"]
        .iter()
        .any(|p| name.starts_with(p))
}

fn programs_in(folder: &Path, depth: u32, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        // the type of the entry itself: links and junctions are not followed
        let Ok(kind) = entry.file_type() else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        if kind.is_dir() && depth < DEPTH && !helper(&name, true) {
            programs_in(&entry.path(), depth + 1, found);
        } else if kind.is_file() && name.to_ascii_lowercase().ends_with(".exe") && !helper(&name, false) {
            found.push(entry.path());
        }
    }
}

fn load(path: &Path) -> Result<(Vec<u8>, Header), String> {
    let length = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if length > FILE_LIMIT {
        return Err(String::from("the file is bigger than 1 GiB"));
    }
    let file = std::fs::read(path).map_err(|e| e.to_string())?;
    let header = parse(&file)?;
    image::relocations(&file, &header)?;
    image::thread_storage(&file, &header)?;
    Ok((file, header))
}

/// The file beside the program that carries the module `name`, if there is one.
fn beside(folder: &Path, name: &str) -> Option<PathBuf> {
    let path = folder.join(format!("{name}.dll"));
    path.is_file().then_some(path)
}

fn judge(path: &Path, in_system: &dyn Fn(&str) -> bool) -> Program {
    let mut program = Program { path: path.to_path_buf(), rejected: None, missing: Vec::new() };
    let (file, header) = match load(path) {
        Ok(loaded) => loaded,
        Err(reason) => {
            program.rejected = Some(reason);
            return program;
        }
    };
    let imports = match image::imports(&file, &header) {
        Ok(imports) => imports,
        Err(reason) => {
            program.rejected = Some(String::from(reason));
            return program;
        }
    };
    // the program and every DLL beside it that it or one of them imports from
    let folder = path.parent().unwrap_or(Path::new("."));
    let mut local = Vec::new();
    let mut tables = vec![imports];
    let mut missing = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut at = 0;
    while at < tables.len() {
        let names: Vec<String> = tables[at].iter().map(|(dll, _)| stem(dll)).collect();
        at += 1;
        for name in names {
            let system = name.starts_with("api-ms-") || super::apinames::SYSTEM_DLLS.contains(&name.as_str());
            if system || !seen.insert(name.clone()) || seen.len() > 256 {
                continue;
            }
            let Some(dll) = beside(folder, &name) else { continue };
            let accepted = load(&dll).and_then(|(file, header)| {
                let imports = image::imports(&file, &header)?;
                Ok((image::exports(&file, &header), imports))
            });
            match accepted {
                Ok((exports, imports)) => {
                    local.push(Module { name, exports });
                    tables.push(imports);
                }
                Err(reason) => {
                    missing.insert((Kind::Absent, format!("{name} (refused: {reason})")));
                }
            }
        }
    }
    for (dll, functions) in tables.iter().flatten() {
        for function in functions {
            let kind = classify(dll, function, &local, in_system);
            if kind != Kind::Present {
                let dll = stem(dll);
                let what = if kind == Kind::Absent { dll } else { format!("{dll}!{function}") };
                missing.insert((kind, what));
            }
        }
    }
    program.missing = missing.into_iter().collect();
    program
}

pub fn scan(roots: &[PathBuf], in_system: &dyn Fn(&str) -> bool) -> Scan {
    let mut found = Vec::new();
    for root in roots {
        programs_in(root, 0, &mut found);
    }
    found.sort();
    Scan { programs: found.iter().map(|p| judge(p, in_system)).collect() }
}
