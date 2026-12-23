//! Where a DLL's file is looked for, as Windows does it, and the functions that change it: `SetDllDirectory`,
//! `AddDllDirectory`, `SetDefaultDllDirectories` and the flags of `LoadLibraryEx`. Also the names of loaded modules.
//!
//! Of the installed Windows only the C runtimes are taken (`RUNTIME_DLLS`): its other DLLs need the system calls of
//! the real Windows. So folders of `PATH` that belong to Windows are passed over.

use super::*;
use alloc::format;

const ALTERED_PATH: u32 = 0x8;
const DLL_LOAD_DIR: u32 = 0x100;
const APPLICATION_DIR: u32 = 0x200;
const USER_DIRS: u32 = 0x400;
const SYSTEM32: u32 = 0x800;
const DEFAULT_DIRS: u32 = 0x1000;
/// With one of these the search is what the flags say, without them it is the old order.
const CHOSEN: u32 = DLL_LOAD_DIR | APPLICATION_DIR | USER_DIRS | SYSTEM32 | DEFAULT_DIRS;
/// Folders a program may add, folders of `PATH` that are looked at, and refused files that are remembered.
const MAX_ADDED: usize = 64;
const MAX_PATH_FOLDERS: usize = 64;
const MAX_REFUSED: usize = 1024;
const FILE_NOT_FOUND: u32 = 126;
const INVALID_PARAMETER: u32 = 87;

/// How the DLL being loaded was asked for: what it needs itself is looked for the same way.
#[derive(Clone, Default)]
pub(super) struct Look {
    flags: u32,
    folder: String, // the DLL's own folder with its separator, "" if it is not searched
}

/// What a process keeps for the search.
#[derive(Default)]
pub(super) struct Search {
    pub(super) look: Look,
    set: Option<String>, // SetDllDirectory: one more folder instead of the current one; "" takes only that away
    added: Vec<(u64, String)>, // AddDllDirectory, by cookie
    cookies: u64,
    defaults: u32,         // SetDefaultDllDirectories
    refused: Vec<String>,  // files that are no DLL DerpOS can load: mapping one again would use up more room each time
    pub(super) error: u32, // why the last LoadLibrary failed
}

/// What the search found.
pub(super) enum Found {
    Loaded(u64),
    File(String, Vec<u8>),
    Refused,
    Missing,
}

/// Is the name a path from a drive or a root? Those are not looked for.
fn is_absolute(name: &str) -> bool {
    name.starts_with(['/', '\\']) || name.get(1..2) == Some(":")
}

/// The file name of a module: `.dll` if it has no extension, a dot at the end stands for "none".
fn with_extension(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or(name);
    match last.strip_suffix('.') {
        Some(_) => String::from(&name[..name.len() - 1]),
        None if last.contains('.') => String::from(name),
        None => format!("{name}.dll"),
    }
}

fn join(folder: &str, name: &str) -> String {
    let separator = if folder.is_empty() || folder.ends_with(['/', '\\']) { "" } else { "\\" };
    format!("{folder}{separator}{name}")
}

/// The folders of a `PATH` that are searched: whole paths outside of `\Windows`.
fn path_folders(path: &str) -> Vec<String> {
    let folders = path.split(';').map(|f| f.trim().trim_matches('"').replace('/', "\\"));
    let whole = folders.filter(|f| f.get(1..3) == Some(":\\"));
    let own = whole.filter(|f| {
        let first = f[3..].split('\\').find(|part| !part.is_empty());
        !first.is_some_and(|part| part.eq_ignore_ascii_case("windows"))
    });
    own.take(MAX_PATH_FOLDERS).collect()
}

/// How a `LoadLibraryEx` call wants its DLL looked for.
pub(super) fn look_for(name: &str, flags: u32) -> Result<Look, u32> {
    let absolute = is_absolute(name);
    if flags & DLL_LOAD_DIR != 0 && !absolute {
        return Err(INVALID_PARAMETER);
    }
    let own = absolute && flags & (DLL_LOAD_DIR | ALTERED_PATH) != 0;
    let folder = name.rfind(['/', '\\']).filter(|_| own).map_or("", |end| &name[..=end]);
    Ok(Look { flags, folder: String::from(folder) })
}

impl Process {
    /// The files that `name` may be, in the order of the search. While the program is being loaded (`loading`) nothing
    /// can be asked: what is not known yet is left out.
    fn dll_candidates(&mut self, name: &str, loading: bool) -> Vec<String> {
        let name = with_extension(name);
        if is_absolute(&name) {
            return alloc::vec![self.dos_path(&name, !loading)];
        }
        let stem = Self::module_stem(&name);
        let runtime = !name.contains(['/', '\\', ':']) && RUNTIME_DLLS.contains(&stem.as_str());
        let installed = runtime.then(|| format!("/@windows/{name}"));
        let look = self.winx.search.look.clone();
        let flags = match look.flags & CHOSEN {
            0 if look.folder.is_empty() => self.winx.search.defaults,
            flags => flags,
        };
        let program = self.winx.folder.clone();
        let mut list = Vec::new();
        // what the manifest names comes first, as with Windows' side-by-side redirection
        if runtime {
            let named = self.assembly_candidates(&stem, &name);
            list.extend(named.iter().map(|path| self.dos_path(path, !loading)));
        }
        // the two C runtimes every program trusts (msvcrt is a KnownDLL on Windows) come from the installed Windows
        // first: a copy planted beside a program must not replace the system's; it is only the fallback
        if matches!(stem.as_str(), "msvcrt" | "ucrtbase") {
            list.extend(installed.clone());
        }
        if flags != 0 {
            let wants = |flag| flags & (flag | DEFAULT_DIRS) != 0;
            if flags & DLL_LOAD_DIR != 0 && !look.folder.is_empty() {
                list.push(self.dos_path(&join(&look.folder, &name), !loading));
            }
            if wants(APPLICATION_DIR) {
                list.push(self.dos_path(&join(&program, &name), !loading));
            }
            if wants(USER_DIRS) {
                let added = self.winx.search.added.iter().map(|(_, folder)| folder);
                let folders: Vec<String> =
                    added.chain(&self.winx.search.set).filter(|f| !f.is_empty()).cloned().collect();
                list.extend(folders.iter().map(|f| self.user_path(&join(f, &name), !loading)));
            }
            if wants(SYSTEM32) {
                list.extend(installed);
            }
            return list;
        }
        let first = if look.folder.is_empty() { &program } else { &look.folder };
        list.push(self.dos_path(&join(first, &name), !loading));
        let set = self.winx.search.set.clone();
        if let Some(folder) = set.as_ref().filter(|f| !f.is_empty()) {
            list.push(self.user_path(&join(folder, &name), !loading));
        }
        list.extend(installed);
        if set.is_none() {
            list.push(self.user_path(&name, !loading));
        }
        let path = if loading {
            let known = self.winx.env.as_ref();
            known.and_then(|e| e.iter().find(|(n, _)| n.eq_ignore_ascii_case("path")).map(|(_, v)| v.clone()))
        } else {
            self.variable("Path")
        };
        let folders = path_folders(&path.unwrap_or_default());
        list.extend(folders.iter().map(|f| self.dos_path(&join(f, &name), !loading)));
        list
    }

    /// Looks for a DLL's file. With `by_path` a file that is loaded already is found by where it lies.
    pub(super) fn find_dll(&mut self, name: &str, by_path: bool, fetch: &mut Fetch<'_>) -> Found {
        let candidates = self.dll_candidates(name, fetch.is_some());
        for (i, path) in candidates.iter().enumerate() {
            if candidates[..i].contains(path) {
                continue;
            }
            if by_path && let Some(base) = self.loaded_from(path) {
                return Found::Loaded(base);
            }
            if self.winx.search.refused.contains(path) {
                return Found::Refused;
            }
            let file = match fetch {
                Some(fetch) => fetch(path),
                None => self.ask(Request::Load(path.clone())).ok(),
            };
            if let Some(file) = file {
                return Found::File(path.clone(), file);
            }
        }
        Found::Missing
    }

    /// Remembers a file that could not be loaded as a DLL.
    pub(super) fn refuse_dll(&mut self, path: String) {
        self.winx.search.error = 193;
        if self.winx.search.refused.len() < MAX_REFUSED {
            self.winx.search.refused.push(path);
        }
    }

    /// The loaded DLL that came from the file `path`.
    pub(super) fn loaded_from(&mut self, path: &str) -> Option<u64> {
        let wanted = self.installation().windows_name(path).to_lowercase();
        let install = self.installation().clone();
        let mut dlls = self.winx.dlls.iter();
        dlls.find(|d| install.windows_name(&d.path).to_lowercase() == wanted).map(|d| d.base)
    }

    /// The file of a module as a whole Windows path; None if it is no module.
    fn module_file(&mut self, module: u64) -> Option<String> {
        let path = if module == 0 || module == IMAGE {
            self.winx.program.clone()
        } else if let Some(dll) = self.winx.dlls.iter().find(|d| d.base == module) {
            dll.path.clone()
        } else {
            format!("/@windows/{}.dll", self.system_module(module)?)
        };
        Some(self.installation().windows_name(&path))
    }

    /// `GetModuleFileName(module, buffer, size)`: the length, or `size` and error 122 if the name had to be cut.
    fn module_file_name(&mut self, [module, buffer, size, _]: [u64; 4], wide: bool) -> u64 {
        let Some(name) = self.module_file(module) else {
            self.set_error(FILE_NOT_FOUND);
            return 0;
        };
        self.cut_name(name, buffer, size, wide)
    }

    /// Writes a module's file name, cut and terminated if the buffer is too small (error 122, `size` returned).
    pub(in crate::process) fn cut_name(&mut self, mut name: String, buffer: u64, size: u64, wide: bool) -> u64 {
        let size = size & 0xFFFF_FFFF;
        let length = |text: &str| if wide { text.encode_utf16().count() } else { text.len() } as u64;
        let cut = length(&name) >= size;
        while !name.is_empty() && length(&name) >= size {
            name.pop();
        }
        if cut {
            self.set_error(122);
        }
        if size != 0 {
            self.put_chars(wide, buffer, size, &name);
        }
        if cut { size } else { length(&name) }
    }

    /// `AddDllDirectory`: a whole path of a folder that exists; the cookie, or a Windows error code.
    fn add_folder(&mut self, name: u64) -> Result<u64, u32> {
        let name = self.wide(name, 1024).ok_or(INVALID_PARAMETER)?;
        if !is_absolute(&name) {
            return Err(INVALID_PARAMETER);
        }
        let folder = self.check_folder(&name)?;
        if self.winx.search.added.len() >= MAX_ADDED {
            return Err(8);
        }
        self.winx.search.cookies += 1;
        let cookie = self.winx.search.cookies;
        self.winx.search.added.push((cookie, folder));
        Ok(cookie)
    }
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let wide = name.ends_with('W');
    let answer = |p: &mut Process, result: Result<u64, u32>| {
        Done::Return(result.unwrap_or_else(|error| {
            p.set_error(error);
            0
        }))
    };
    match name {
        "GetModuleFileNameA" | "GetModuleFileNameW" => Done::Return(p.module_file_name(a, wide)),
        "SetDllDirectoryA" | "SetDllDirectoryW" => {
            let folder = match a[0] {
                0 => Ok(None),
                at => p.text_of(at, -1, wide).filter(|f| !f.contains(';')).map(Some).ok_or(INVALID_PARAMETER),
            };
            let done = folder.map(|folder| {
                p.winx.search.set = folder;
                1
            });
            answer(p, done)
        }
        // GetDllDirectory(size, buffer)
        "GetDllDirectoryA" | "GetDllDirectoryW" => {
            let folder = p.winx.search.set.clone().unwrap_or_default();
            Done::Return(p.put_chars(wide, a[1], a[0] & 0xFFFF_FFFF, &folder))
        }
        "SetDefaultDllDirectories" => {
            let flags = a[0] as u32;
            let known = APPLICATION_DIR | USER_DIRS | SYSTEM32 | DEFAULT_DIRS;
            if flags == 0 || flags & !known != 0 {
                return answer(p, Err(INVALID_PARAMETER));
            }
            p.winx.search.defaults = flags;
            Done::Return(1)
        }
        "AddDllDirectory" => {
            let cookie = p.add_folder(a[0]);
            answer(p, cookie)
        }
        "RemoveDllDirectory" => {
            let at = p.winx.search.added.iter().position(|(cookie, _)| *cookie == a[0]);
            let done = at.map(|at| p.winx.search.added.remove(at)).map(|_| 1).ok_or(INVALID_PARAMETER);
            answer(p, done)
        }
        _ => Done::Next,
    }
}

pub(super) fn selftest() -> bool {
    let folders = path_folders("C:\\Windows\\system32;c:\\windows; \"D:\\Tools\\bin\" ;.;rel;E:/x/;\u{e4}:\\a;");
    with_extension("a") == "a.dll"
        && with_extension("x.y\\a") == "x.y\\a.dll"
        && with_extension("a.") == "a"
        && with_extension("a.ax") == "a.ax"
        && folders == ["D:\\Tools\\bin", "E:\\x\\"]
        && look_for("C:\\a\\b.dll", ALTERED_PATH).is_ok_and(|l| l.folder == "C:\\a\\")
        && look_for("b.dll", ALTERED_PATH).is_ok_and(|l| l.folder.is_empty())
        && look_for("b.dll", DLL_LOAD_DIR).is_err()
}
