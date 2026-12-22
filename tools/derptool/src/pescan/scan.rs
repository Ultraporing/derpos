//! Walking folders (read only) and judging every program with the DLLs beside it.

use super::classify::{Kind, Module, classify, stem};
use super::image;
use super::modulenames::SYSTEM_DLLS;
use super::pecheck::{DLL_ROOM, Header, parse};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Files above this are not read; images are at most 256 MiB, the rest is data appended to them.
const FILE_LIMIT: u64 = 1 << 29;
/// Imported and exported names of all DLLs beside one program, so that hostile folders cannot fill the memory.
const NAMES_LIMIT: usize = 1 << 18;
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

/// A file the loader's checks accept, with its headers; else why it is refused.
fn load(path: &Path, main: bool) -> Result<(Vec<u8>, Header), String> {
    let length = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if length > FILE_LIMIT {
        return Err(String::from("the file is bigger than 512 MiB"));
    }
    let file = std::fs::read(path).map_err(|e| e.to_string())?;
    let header = parse(&file)?;
    image::relocations(&file, &header)?;
    if main {
        image::thread_storage(&file, &header)?;
    }
    Ok((file, header))
}

/// The file beside the program that an import of `name` means, if there is one. A name is a file name: one with a
/// folder or a drive in it, or a link, is not followed.
pub fn beside(folder: &Path, name: &str) -> Option<PathBuf> {
    if name.contains(['/', '\\', ':']) || name.chars().any(char::is_control) {
        return None;
    }
    let path = folder.join(if name.contains('.') { String::from(name) } else { format!("{name}.dll") });
    std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file()).then_some(path)
}

type Imports = Vec<(String, Vec<String>)>;

/// The DLLs beside a program that the loader would load, the import tables and what was refused.
struct Loaded {
    local: Vec<Module>,
    tables: Vec<Imports>,
    refused: BTreeSet<(Kind, String)>,
}

fn load_beside(folder: &Path, imports: Imports) -> Loaded {
    let mut loaded = Loaded { local: Vec::new(), tables: vec![imports], refused: BTreeSet::new() };
    let mut seen = BTreeSet::new();
    let (mut at, mut room, mut names) = (0, 0, 0);
    while at < loaded.tables.len() {
        let wanted: Vec<String> = loaded.tables[at]
            .iter()
            // the loader does not load a DLL for imports by number
            .filter(|(_, functions)| functions.iter().any(|f| !f.starts_with('#')))
            .map(|(dll, _)| dll.to_ascii_lowercase())
            .collect();
        at += 1;
        for mut dll in wanted {
            if dll.starts_with("api-ms-win-crt-") {
                dll = String::from("ucrtbase.dll");
            }
            let name = stem(&dll);
            let system = name.starts_with("api-ms-") || SYSTEM_DLLS.contains(&name.as_str());
            if system || !seen.insert(name.clone()) || seen.len() > 256 || names > NAMES_LIMIT {
                continue;
            }
            let Some(path) = beside(folder, &dll) else { continue };
            let accepted = load(&path, false).and_then(|(file, header)| {
                let imports = image::imports(&file, &header)?;
                Ok((image::exports(&file, &header), imports, header.size.next_multiple_of(0x1_0000)))
            });
            match accepted {
                Ok((_, _, size)) if room + size >= DLL_ROOM => {
                    let what = format!("{name} (no room: the DLLs beside the program are over 80 MiB together)");
                    loaded.refused.insert((Kind::Absent, what));
                }
                Ok((exports, imports, size)) => {
                    room += size;
                    names += exports.len() + imports.iter().map(|(_, f)| f.len()).sum::<usize>();
                    loaded.local.push(Module { name, exports });
                    loaded.tables.push(imports);
                }
                Err(reason) => {
                    loaded.refused.insert((Kind::Absent, format!("{name} (refused: {reason})")));
                }
            }
        }
    }
    loaded
}

fn judge(path: &Path, in_system: &dyn Fn(&str) -> bool) -> Program {
    let mut program = Program { path: path.to_path_buf(), rejected: None, missing: Vec::new() };
    let checked = load(path, true).and_then(|(file, header)| Ok(image::imports(&file, &header)?));
    let imports = match checked {
        Ok(imports) => imports,
        Err(reason) => {
            program.rejected = Some(reason);
            return program;
        }
    };
    let folder = path.parent().unwrap_or(Path::new("."));
    let Loaded { local, tables, refused: mut missing } = load_beside(folder, imports);
    for (dll, functions) in tables.iter().flatten() {
        for function in functions {
            let kind = classify(dll, function, &local, in_system);
            if kind != Kind::Present {
                let dll = stem(dll);
                // a DLL that is not there is named once, a function it lacks by name
                let there = local.iter().any(|m| m.name == dll);
                let what = if kind == Kind::Absent && !there { dll } else { format!("{dll}!{function}") };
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
