//! Loading DLLs and finding exports.

use super::*;

/// `userland/windows/shlwapi`, built by build.rs.
static SHLWAPI: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shlwapi.dll"));
/// `userland/windows/winbase`: the functions of `USER_NAMES`.
static DERPBASE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/derpbase.dll"));
/// `userland/windows/dsound`: DirectSound, for programs without a `dsound.dll` of their own.
static DSOUND: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dsound.dll"));
use dllsearch::Found;
use pecheck::DLL_ROOM;

/// The DLLs above.
const OWN_DLLS: [&str; 2] = ["shlwapi", "derpbase"];
/// How deep DLLs may need DLLs, forwarders included.
const DEPTH: u32 = 8;
/// Handles of the system's modules, which are not files: this plus 64 KiB for each.
const SYSTEM_HANDLES: u64 = 0x7FFF_0000;
/// Bytes of export names of one DLL, and of all before no more is loaded.
const NAME_BYTES: usize = 16 << 20;
const NOT_FOUND: u32 = 126;

/// Does DerpOS provide the module's functions itself? Of the C runtimes it has the most used functions, for a program
/// whose runtime is not there.
fn is_provided(stem: &str) -> bool {
    SYSTEM_DLLS.contains(&stem)
        || stem.starts_with("api-ms-")
        || matches!(stem, "msvcrt" | "ucrtbase" | "vcruntime140" | "vcruntime140_1")
}

impl Process {
    /// Remember that a module is not available, so that it is not fetched again; the list has a limit.
    fn note_absent(&mut self, stem: String) {
        if self.winx.absent.len() < 1024 {
            self.winx.absent.push(stem);
        }
    }

    /// Which DLL an address of a Windows program lies in, as `name+offset`.
    pub(in crate::process) fn dll_at(&self, address: u64) -> Option<String> {
        let below = self.winx.dlls.iter().filter(|d| d.base <= address && address < STUBS + IMAGE);
        below.max_by_key(|d| d.base).map(|d| alloc::format!("{}+{:#x}", d.stem, address - d.base))
    }

    /// The functions a DLL exports, by name and by number (`#n`), sorted, and where its export directory lies: an
    /// address in there is no function but the name of one in another DLL (a forwarder, `export_address`).
    pub(super) fn exports(&mut self, image: u64) -> (Vec<(String, u64)>, core::ops::Range<u64>) {
        let mut list = Vec::new();
        let mut range = 0..0;
        let mut bytes = 0;
        let _ = (|| -> Result<(), &'static str> {
            let pe = self.read_dword(image + 0x3C)? as u64;
            let directory = self.read_dword(image + pe + 24 + 112)? as u64;
            let directory_size = self.read_dword(image + pe + 24 + 116)? as u64;
            if directory == 0 {
                return Ok(());
            }
            range = image + directory..image + directory + directory_size;
            let (base, total) =
                (self.read_dword(image + directory + 16)? as u64, self.read_dword(image + directory + 20)?);
            let (functions, names, ordinals, count) = (
                self.read_dword(image + directory + 28)? as u64,
                self.read_dword(image + directory + 32)? as u64,
                self.read_dword(image + directory + 36)? as u64,
                (self.read_dword(image + directory + 24)? as u64).min(65536),
            );
            // every function by its number (`#n`), for imports by ordinal; a hostile table is cut at 64 K entries
            for i in 0..(total as u64).min(65536) {
                // a damaged table ends only this list; the exports by name below still load
                let Ok(function) = self.read_dword(image + functions + i * 4).map(u64::from) else { break };
                if function != 0 {
                    list.push((alloc::format!("#{}", base.wrapping_add(i) & 0xFFFF), image + function));
                }
            }
            for i in 0..count {
                let name = self.read_dword(image + names + i * 4)? as u64;
                let ordinal = self.read_word16(image + ordinals + i * 2)? as u64;
                let function = self.read_dword(image + functions + ordinal * 4)? as u64;
                let name = self.c_string(image + name)?;
                bytes += name.len();
                if bytes > NAME_BYTES {
                    break; // a hostile table may point at one long name again and again
                }
                list.push((name, image + function));
            }
            Ok(())
        })();
        list.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        (list, range)
    }

    /// The function `wanted` (a name, or `#n`) of the DLL at `base`. A forwarder names it as `module.function`: that
    /// module is loaded when somebody asks for the function, as on Windows. A chain that is too long ends in None.
    pub(super) fn export_address(&mut self, base: u64, wanted: &str, depth: u32, fetch: &mut Fetch<'_>) -> Option<u64> {
        let dll = self.winx.dlls.iter().find(|d| d.base == base)?;
        let at = dll.exports.binary_search_by(|(name, _)| name.as_str().cmp(wanted)).ok()?;
        let address = dll.exports[at].1;
        if !dll.directory.contains(&address) {
            return Some(address);
        }
        if depth > DEPTH {
            return None;
        }
        let target = self.c_string(address).ok()?;
        let (module, function) = target.rsplit_once('.')?;
        match self.load_library(&alloc::format!("{module}.dll"), depth + 1, fetch) {
            Some(base) => self.export_address(base, function, depth + 1, fetch),
            None => self.system_function(&Self::module_stem(module), function),
        }
    }

    /// A function (a name, or `#n`) of a module DerpOS provides itself; None if it is not implemented.
    fn system_function(&mut self, stem: &str, function: &str) -> Option<u64> {
        let function = match function.strip_prefix('#') {
            Some(number) => ordinals::known(stem, number.parse().ok()?)?,
            None => function,
        };
        let implemented = [USER_NAMES, API, MORE_API].iter().any(|names| names.contains(&function));
        if !is_provided(stem) || !implemented { None } else { self.stub_for(function).ok() }
    }

    /// The name of the system's module with this handle (`LoadLibrary` gave it).
    pub(super) fn system_module(&self, handle: u64) -> Option<&str> {
        let index = handle.checked_sub(SYSTEM_HANDLES).filter(|at| at % 0x1_0000 == 0)? / 0x1_0000;
        self.winx.modules.get(usize::try_from(index).ok()?).map(String::as_str)
    }

    /// The module of this name, or with this path, if it is loaded: a DLL, or the program.
    fn find_module(&mut self, name: &str) -> Option<u64> {
        let mut stem = Self::module_stem(name);
        if stem.starts_with("api-ms-win-crt-") {
            stem = String::from("ucrtbase");
        }
        if name.contains(['/', '\\', ':']) && !is_provided(&stem) && !OWN_DLLS.contains(&stem.as_str()) {
            let path = self.user_path(name, true);
            let program = self.winx.program.clone();
            let install = self.installation();
            let same = install.windows_name(&path).to_lowercase() == install.windows_name(&program).to_lowercase();
            return if same { Some(IMAGE) } else { self.loaded_from(&path) };
        }
        if let Some(dll) = self.winx.dlls.iter().find(|d| d.stem == stem) {
            return Some(dll.base);
        }
        // the system's modules are not files: they stand in as the program
        let program = self.winx.program.rsplit(['/', '\\']).next().unwrap_or("");
        (is_provided(&stem) || program.eq_ignore_ascii_case(name)).then_some(IMAGE)
    }

    /// Where the program lies: its DLLs are looked for in that folder first, as Windows does.
    pub(in crate::process) fn set_program_folder(&mut self, program: &str) {
        self.winx.folder = String::from(program.rfind(['/', '\\']).map_or("", |end| &program[..=end]));
        self.winx.program = String::from(program);
        self.own.image.lock().1 = String::from(program);
    }

    /// The module an address lies in: a DLL, or the program.
    fn module_at(&self, address: u64) -> Option<u64> {
        let dll = self.winx.dlls.iter().find(|d| (d.base..d.base + d.size).contains(&address)).map(|d| d.base);
        dll.or_else(|| (IMAGE..DLL_AREA).contains(&address).then_some(IMAGE))
    }

    /// `GetModuleHandleEx(flags, name or address, &module)`: the module by its name, or the one an address lies in.
    fn module_handle_ex(&mut self, [flags, what, out, _]: [u64; 4], wide: bool) -> bool {
        const FROM_ADDRESS: u64 = 4;
        let module = if what == 0 {
            Some(IMAGE)
        } else if flags & FROM_ADDRESS != 0 {
            self.module_at(what)
        } else {
            let name = if wide { self.wide(what, 260) } else { self.path(what) };
            name.and_then(|name| self.find_module(&name))
        };
        self.store_qword(out, module.unwrap_or(0));
        if module.is_none() {
            self.set_error(NOT_FOUND);
        }
        module.is_some()
    }

    /// Loads a DLL from a file (once), or finds it if it is loaded; None for the system's modules and missing files.
    pub(super) fn load_library(&mut self, name: &str, depth: u32, fetch: &mut Fetch<'_>) -> Option<u64> {
        let mut stem = Self::module_stem(name);
        let mut name = name;
        // the C runtime's API sets are all one file; with it beside the program it comes from there
        if stem.starts_with("api-ms-win-crt-") {
            (stem, name) = (String::from("ucrtbase"), "ucrtbase.dll");
        }
        // a name finds the DLL of that name wherever it came from, a path only the one that lies there
        let own = OWN_DLLS.contains(&stem.as_str());
        let by_path = name.contains(['/', '\\', ':']) && fetch.is_none() && !own;
        if !by_path && let Some(dll) = self.winx.dlls.iter().find(|d| d.stem == stem) {
            return Some(self.needed(dll.base));
        }
        // every DLL keeps its export list in kernel memory: a program that names hundreds of them must not use it all
        let exported: usize = self.winx.dlls.iter().map(|d| d.exports.len()).sum();
        let names: usize = self.winx.dlls.iter().map(|d| d.names).sum();
        if depth > DEPTH
            || self.winx.dlls.len() >= 128
            || exported >= 1 << 19
            || names >= NAME_BYTES
            || stem.starts_with("api-ms-")
            || SYSTEM_DLLS.contains(&stem.as_str())
            || (!by_path && self.winx.absent.contains(&stem))
        {
            return None;
        }
        // DerpOS's own, whatever lies beside the program
        let found = match stem.as_str() {
            "shlwapi" => Found::File(String::from("/@windows/shlwapi.dll"), SHLWAPI.to_vec()),
            "derpbase" => Found::File(String::from("/@windows/derpbase.dll"), DERPBASE.to_vec()),
            "dsound" => self.find_dsound(name, by_path, fetch),
            _ => self.find_dll(name, by_path, fetch),
        };
        let (path, file) = match found {
            Found::File(path, file) => (path, file),
            Found::Loaded(base) => return Some(self.needed(base)),
            Found::Refused | Found::Missing => {
                if matches!(found, Found::Refused) {
                    self.winx.search.error = 193;
                }
                if !by_path {
                    self.note_absent(stem);
                }
                return None;
            }
        };
        let word = |at: usize| file.get(at..at + 4).and_then(|b| Some(u32::from_le_bytes(b.try_into().ok()?) as usize));
        let size = word(0x3C).and_then(|pe| word(pe + 24 + 56)).map(|size| size as u64);
        let base = if self.winx.next_dll == 0 { DLL_AREA } else { self.winx.next_dll };
        let next = size.map(|size| base + size.div_ceil(0x1_0000) * 0x1_0000);
        let (Some(size), Some(next)) = (size, next.filter(|&next| next < DLL_AREA + DLL_ROOM)) else {
            self.refuse_dll(path);
            return None;
        };
        self.winx.next_dll = next;
        let look = self.winx.search.look.clone();
        let module = Dll {
            stem,
            path: path.clone(),
            base,
            size,
            exports: Vec::new(),
            names: 0,
            directory: 0..0,
            look,
            refs: 0,
            pinned: own || path == "/@windows/dsound.dll",
            needs: Vec::new(),
        };
        let before = (self.winx.dlls.len(), self.winx.init.len(), self.winx.tls_modules.len());
        self.winx.loading.push(base);
        let mapped = self.map_image(&file, base, Some(module), depth + 1, fetch);
        self.winx.loading.pop();
        let Ok((entry, _)) = mapped else {
            // what was loaded for it may import from it (DLLs may need each other): all of that goes too, with the calls
            // of its DllMain and TLS callbacks. Nothing older points there, imports are filled one DLL after the other.
            // The memory stays used, so that a new DLL never lies where an old address may still point.
            self.winx.dlls.truncate(before.0);
            self.winx.init.truncate(before.1);
            self.winx.tls_modules.truncate(before.2);
            // once is enough: a refused DLL is not mapped again for every function
            self.refuse_dll(path);
            return None;
        };
        if entry != base {
            self.winx.init.push(dllcalls::Notify { function: entry, module: base, main: true });
        }
        Some(self.needed(base))
    }

    /// `dsound.dll`: the program's own file wins, DerpOS's stands in for a name that finds none and for the path of
    /// the installed one. Any other path without a file finds nothing.
    fn find_dsound(&mut self, name: &str, by_path: bool, fetch: &mut Fetch<'_>) -> Found {
        const OWN: &str = "/@windows/dsound.dll";
        let installed = by_path && installed_dsound(name);
        if installed && let Some(base) = self.loaded_from(OWN) {
            return Found::Loaded(base);
        }
        let found = if installed { Found::Missing } else { self.find_dll(name, by_path, fetch) };
        match found {
            Found::Missing if installed || !by_path => Found::File(String::from(OWN), DSOUND.to_vec()),
            found => found,
        }
    }

    /// The DLL that is being mapped, if there is one, needs the DLL at `base`.
    fn needed(&mut self, base: u64) -> u64 {
        if let Some(&parent) = self.winx.loading.last()
            && parent != base
            && let Some(dll) = self.winx.dlls.iter_mut().find(|d| d.base == parent)
            && !dll.needs.contains(&base)
        {
            dll.needs.push(base);
        }
        base
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    match name {
        "GetModuleHandleA" | "GetModuleHandleW" => {
            if a[0] == 0 {
                return Done::Return(IMAGE);
            }
            let module = p.text_of(a[0], -1, name.ends_with('W')).and_then(|m| p.find_module(&m));
            if module.is_none() {
                p.set_error(NOT_FOUND);
            }
            Done::Return(module.unwrap_or(0))
        }
        "GetModuleHandleExA" | "GetModuleHandleExW" => Done::Return(p.module_handle_ex(a, name.ends_with('W')) as u64),
        // RtlPcToFileHeader(pc, &base): a C++ throw finds its module with it, msvcrt.dll already when it starts
        "RtlPcToFileHeader" => {
            let base = p.module_at(a[0]).unwrap_or(0);
            p.store_qword(a[1], base);
            Done::Return(base)
        }
        "LoadLibraryA" | "LoadLibraryW" => load_call(p, rsp, a[0], name.ends_with('W'), 0),
        "LoadLibraryExA" | "LoadLibraryExW" => load_call(p, rsp, a[0], name.ends_with('W'), a[2] as u32),
        "GetProcAddress" => procedure_call(p, rsp, a[0], a[1]),
        _ => Done::Next,
    }
}

/// `LoadLibrary`: the DLL's base, or a handle that stands for a module of the system.
fn load_call(p: &mut Process, rsp: u64, name: u64, wide: bool, flags: u32) -> Done {
    let name = p.text_of(name, -1, wide).filter(|n| !n.is_empty()).ok_or(87);
    let look = name.and_then(|name| Ok((dllsearch::look_for(&name, flags)?, name)));
    let (look, name) = match look {
        Ok(found) => found,
        Err(error) => {
            p.set_error(error);
            return Done::Return(0);
        }
    };
    // what was missing before may be there now: another folder, or a file the program wrote
    p.winx.absent.clear();
    p.winx.search.error = NOT_FOUND;
    p.winx.search.look = look;
    let found = p.load_library(&name, 0, &mut None);
    p.winx.search.look = Default::default();
    if found.is_some() {
        if let Some(dll) = found.and_then(|base| p.winx.dlls.iter_mut().find(|d| d.base == base)) {
            dll.refs = dll.refs.saturating_add(1);
        }
        return p.attach(rsp, found.unwrap_or(0));
    }
    // the same name gives the same handle, and only names of the system are kept
    let stem = Process::module_stem(&name);
    let known = p.winx.modules.iter().position(|m| *m == stem);
    if known.is_none() && (!is_provided(&stem) || p.winx.modules.len() >= 1024) {
        p.set_error(p.winx.search.error);
        return Done::Return(0);
    }
    let index = known.unwrap_or_else(|| {
        p.winx.modules.push(stem);
        p.winx.modules.len() - 1
    });
    Done::Return(SYSTEM_HANDLES + index as u64 * 0x1_0000)
}

/// `GetProcAddress(module, name or number)`. A function that is not implemented is not there: the program falls back
/// or does without.
fn procedure_call(p: &mut Process, rsp: u64, module: u64, name: u64) -> Done {
    let function = if name < 0x1_0000 {
        Some(alloc::format!("#{name}"))
    } else {
        p.path(name).filter(|n| !n.starts_with('#')) // a number is not asked for as text
    };
    let look = p.winx.dlls.iter().find(|d| d.base == module).map(|d| d.look.clone());
    let found = match (function, look) {
        (None, _) => None,
        (Some(function), Some(look)) => {
            // a forwarder loads its DLL from where this one's own were looked for
            p.winx.absent.clear();
            p.winx.search.look = look;
            p.winx.loading.push(module);
            let found = p.export_address(module, &function, 0, &mut None);
            p.winx.loading.pop();
            p.winx.search.look = Default::default();
            found
        }
        (Some(function), None) => {
            let stem = p.system_module(module).map_or_else(|| String::from("kernel32"), String::from);
            p.system_function(&stem, &function)
        }
    };
    if found.is_none() {
        p.set_error(127);
        if !p.winx.init.is_empty() {
            p.late_error(127);
        }
    }
    p.attach(rsp, found.unwrap_or(0))
}
