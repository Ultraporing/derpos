//! Loading DLLs and finding exports.

use super::*;

/// `userland/windows/shlwapi`, built by build.rs.
static SHLWAPI: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shlwapi.dll"));
/// `userland/windows/winbase`: the functions of `USER_NAMES`.
static DERPBASE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/derpbase.dll"));
use pecheck::DLL_ROOM;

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

    /// The functions a loaded DLL exports by name.
    fn exports(&mut self, image: u64) -> Vec<(String, u64)> {
        let mut list = Vec::new();
        let _ = (|| -> Result<(), &'static str> {
            let pe = self.read_dword(image + 0x3C)? as u64;
            let directory = self.read_dword(image + pe + 24 + 112)? as u64;
            let directory_size = self.read_dword(image + pe + 24 + 116)? as u64;
            if directory == 0 {
                return Ok(());
            }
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
                if function != 0 && !(function >= directory && function < directory + directory_size) {
                    list.push((alloc::format!("#{}", base.wrapping_add(i) & 0xFFFF), image + function));
                }
            }
            for i in 0..count {
                let name = self.read_dword(image + names + i * 4)? as u64;
                let ordinal = self.read_word16(image + ordinals + i * 2)? as u64;
                let function = self.read_dword(image + functions + ordinal * 4)? as u64;
                // an address inside the export directory is a forwarder to another module: not supported
                if function >= directory && function < directory + directory_size {
                    continue;
                }
                list.push((self.c_string(image + name)?, image + function));
            }
            Ok(())
        })();
        list
    }

    /// The folder the program was started from: its DLLs are looked for there first, as Windows does.
    pub(in crate::process) fn set_program_folder(&mut self, program: &str) {
        self.winx.folder = String::from(program.rfind(['/', '\\']).map_or("", |end| &program[..=end]));
    }

    /// A DLL's file: a bare name is looked for beside the program, a runtime DLL then in the installed Windows, then in
    /// the current folder.
    fn fetch_dll(&mut self, name: &str, fetch: &mut Fetch<'_>) -> Option<Vec<u8>> {
        let bare = !name.contains(['/', '\\', ':']);
        let beside = (bare && !self.winx.folder.is_empty()).then(|| alloc::format!("{}{name}", self.winx.folder));
        let runtime = bare && RUNTIME_DLLS.contains(&Self::module_stem(name).as_str());
        let installed = runtime.then(|| alloc::format!("/@windows/{name}"));
        // as Windows searches: the installed runtime before the current folder, unless that is the program's folder
        let current = [Some(name), installed.as_deref()];
        // the two C runtimes every program trusts (msvcrt is a KnownDLL on Windows) come from the installed Windows
        // first: a copy planted beside a program must not replace the system's; it is only the fallback
        let system_first = matches!(Self::module_stem(name).as_str(), "msvcrt" | "ucrtbase") && installed.is_some();
        let order = match beside.as_deref() {
            Some(beside) if system_first => [current[1], Some(beside), current[0]],
            Some(beside) => [Some(beside), current[1], current[0]],
            None => [current[0], current[1], None],
        };
        for name in order.into_iter().flatten() {
            let mut path = self.dos_path(name, fetch.is_none());
            if !path.rsplit('/').next().unwrap_or("").contains('.') {
                path.push_str(".dll");
            }
            let file = match fetch {
                Some(fetch) => fetch(&path),
                None => self.ask(Request::Load(path)).ok(),
            };
            if file.is_some() {
                return file;
            }
        }
        None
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
            let stem = name.map(|n| Self::module_stem(&n)).unwrap_or_default();
            let dll = self.winx.dlls.iter().find(|d| d.stem == stem).map(|d| d.base);
            // the system's modules are not files: they stand in as the program, as for GetModuleHandle
            dll.or_else(|| (SYSTEM_DLLS.contains(&stem.as_str()) || stem.starts_with("api-ms-")).then_some(IMAGE))
        };
        self.store_qword(out, module.unwrap_or(0));
        if module.is_none() {
            self.win_error = 126;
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
        if let Some(dll) = self.winx.dlls.iter().find(|d| d.stem == stem) {
            return Some(dll.base);
        }
        // every DLL keeps its export list in kernel memory: a program that names hundreds of them must not use it all
        let exported: usize = self.winx.dlls.iter().map(|d| d.exports.len()).sum();
        if depth > 8
            || self.winx.dlls.len() >= 128
            || exported >= 1 << 19
            || stem.starts_with("api-ms-")
            || SYSTEM_DLLS.contains(&stem.as_str())
            || self.winx.absent.contains(&stem)
        {
            return None;
        }
        // DerpOS's own, whatever lies beside the program
        let own = match stem.as_str() {
            "shlwapi" => Some(SHLWAPI.to_vec()),
            "derpbase" => Some(DERPBASE.to_vec()),
            _ => None,
        };
        let Some(file) = own.or_else(|| self.fetch_dll(name, fetch)) else {
            self.note_absent(stem);
            return None;
        };
        let word = |at: usize| file.get(at..at + 4).and_then(|b| Some(u32::from_le_bytes(b.try_into().ok()?) as usize));
        let size = word(0x3C).and_then(|pe| word(pe + 24 + 56)).map(|size| size as u64);
        let base = if self.winx.next_dll == 0 { DLL_AREA } else { self.winx.next_dll };
        let next = size.map(|size| base + size.div_ceil(0x1_0000) * 0x1_0000);
        let (Some(size), Some(next)) = (size, next.filter(|&next| next < DLL_AREA + DLL_ROOM)) else {
            // refused once is refused: the file is not read again for every import
            self.note_absent(stem);
            return None;
        };
        self.winx.next_dll = next;
        let Ok((entry, _)) = self.map_image(&file, base, false, depth + 1, fetch) else {
            // once is enough: a refused DLL is not fetched and mapped again for every function
            self.note_absent(stem);
            return None;
        };
        if entry != base {
            self.winx.init.push((entry, base));
        }
        let exports = self.exports(base);
        self.winx.dlls.push(Dll { stem, base, size, exports });
        Some(base)
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let none = Done::Return(0);
    match name {
        "GetModuleHandleA" | "GetModuleHandleW" => {
            if a[0] != 0 {
                let module = if name == "GetModuleHandleA" { p.path(a[0]) } else { p.wide(a[0], 260) };
                let stem = module.map(|m| Process::module_stem(&m)).unwrap_or_default();
                if let Some(dll) = p.winx.dlls.iter().find(|d| d.stem == stem) {
                    return Done::Return(dll.base);
                }
            }
            Done::Return(IMAGE)
        }
        "GetModuleHandleExA" | "GetModuleHandleExW" => Done::Return(p.module_handle_ex(a, name.ends_with('W')) as u64),
        // DLLs get no thread notifications anyway
        "DisableThreadLibraryCalls" => Done::Return(1),
        // RtlPcToFileHeader(pc, &base): a C++ throw finds its module with it, msvcrt.dll already when it starts
        "RtlPcToFileHeader" => {
            let base = p.module_at(a[0]).unwrap_or(0);
            p.store_qword(a[1], base);
            Done::Return(base)
        }
        "GetModuleFileNameW" => {
            let n = p.put_wide(a[1], a[2], "C:\\program.exe");
            Done::Return(n.min(a[2]))
        }
        // LoadLibraryA and GetProcAddress: a module is only a name, a function is a stub
        "LoadLibraryA" | "LoadLibraryW" | "LoadLibraryExW" => {
            let module = if name == "LoadLibraryA" { p.path(a[0]) } else { p.wide(a[0], 260) };
            let Some(module) = module else { return none };
            if let Some(base) = p.load_library(&module, 0, &mut None) {
                // what was just loaded gets its TLS callbacks and DllMain(module, DLL_PROCESS_ATTACH, 0) before
                // LoadLibrary returns
                let calls: Vec<(u64, [u64; 4])> =
                    core::mem::take(&mut p.winx.init).into_iter().map(|(f, m)| (f, [m, 1, 0, 0])).collect();
                return p.call_chain(rsp, &calls, Some(base));
            }
            // the same name gives the same handle, and the table has a limit: a program cannot grow it without end
            let index = match p.winx.modules.iter().position(|m| *m == module) {
                Some(i) => i + 1,
                None if p.winx.modules.len() < 1024 => {
                    p.winx.modules.push(module);
                    p.winx.modules.len()
                }
                None => {
                    p.win_error = 8;
                    return none;
                }
            };
            Done::Return(0x7FFE_0000 + index as u64 * 0x1_0000)
        }
        "FreeLibrary" => Done::Return(1),
        "GetProcAddress" => {
            if a[1] < 0x1_0000 {
                // by ordinal: only a DLL that came from a file has numbers
                let wanted = alloc::format!("#{}", a[1]);
                let found = p.winx.dlls.iter().find(|d| d.base == a[0]);
                if let Some((_, address)) = found.and_then(|d| d.exports.iter().find(|(n, _)| *n == wanted)) {
                    return Done::Return(*address);
                }
                p.win_error = 127;
                return none;
            }
            let Some(function) = p.path(a[1]) else { return none };
            if let Some(dll) = p.winx.dlls.iter().find(|d| d.base == a[0]) {
                return match dll.exports.iter().find(|(n, _)| *n == function) {
                    Some((_, address)) => Done::Return(*address),
                    None => {
                        p.win_error = 127;
                        none
                    }
                };
            }
            // a function that is not implemented is not there: the program falls back or does without
            if !NATIVE_NAMES.contains(&function.as_str())
                && !USER_NAMES.contains(&function.as_str())
                && !API.contains(&function.as_str())
            {
                p.win_error = 127;
                return none;
            }
            match p.stub_for(&function) {
                Ok(address) => Done::Return(address),
                Err(_) => none,
            }
        }
        _ => Done::Next,
    }
}
