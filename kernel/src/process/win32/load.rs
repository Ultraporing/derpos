//! `LoadLibrary`, `GetProcAddress` and `FreeLibrary` of a running 32 bit program. Their stubs lead to code (`start.rs`)
//! that takes the loader lock, calls here, makes the calls that were listed (`notify.rs`) and returns their result.

use super::dlls::{DSOUND_PATH, Loader, candidates, file_name, is_kernel, is_system, stem};
use super::modules::{KERNEL, is_program};
use super::stubs::Stubs;
use super::*;
use crate::process::{Request, winapi};
use alloc::format;

/// ERROR_NOT_SUPPORTED
const NOT_SUPPORTED: u32 = 50;
/// ERROR_NOT_ENOUGH_MEMORY, ERROR_INVALID_PARAMETER, ERROR_MOD_NOT_FOUND, ERROR_PROC_NOT_FOUND,
/// ERROR_BAD_EXE_FORMAT
const NO_MEMORY: u32 = 8;
const INVALID: u32 = 87;
const NO_MODULE: u32 = 126;
const NO_FUNCTION: u32 = 127;
const BAD_FORMAT: u32 = 193;
/// The flags of `LoadLibraryEx`: DONT_RESOLVE_DLL_REFERENCES and the ways to load a file as data only, then
/// LOAD_WITH_ALTERED_SEARCH_PATH and LOAD_LIBRARY_SEARCH_*.
const AS_DATA: u32 = 0x1 | 0x2 | 0x20 | 0x40;
const ALTERED_PATH: u32 = 0x8;
const DLL_LOAD_DIR: u32 = 0x100;
const APPLICATION_DIR: u32 = 0x200;
const SYSTEM32: u32 = 0x800;
const DEFAULT_DIRS: u32 = 0x1000;
/// All of LOAD_LIBRARY_SEARCH_*: with one of them only the places it names are searched (USER_DIRS has none here).
const SEARCH: u32 = 0x1F00;
/// What `GetProcAddress` returns to its stub when a forwarder has to be followed under the loader lock.
const LOCKED: u32 = u32::MAX;

/// The Windows error of a DLL that could not be loaded: a limit, or a file that is no good.
fn error_code(message: &str) -> u32 {
    let limit = ["not enough memory", "the DLLs of the program", "too many functions"];
    if limit.iter().any(|start| message.starts_with(start)) { NO_MEMORY } else { BAD_FORMAT }
}

/// Is the name a path from a drive or a root?
fn is_absolute(name: &str) -> bool {
    name.starts_with(['/', '\\']) || name.get(1..2) == Some(":")
}

impl Process {
    /// Runs `work` on the loader, which may read files meanwhile. What it loaded is put into the program's memory;
    /// after an error nothing of it stays. Err is a Windows error code.
    fn with_loader<T>(
        &mut self,
        work: impl FnOnce(&mut Loader, dlls::Fetch<'_>) -> Result<T, &'static str>,
    ) -> Result<T, u32> {
        let mut loader = core::mem::take(&mut self.win32.as_mut().ok_or(NO_MODULE)?.loader);
        let (modules, order) = (loader.modules.len(), loader.order.len());
        // what was missing before may be there now: a file the program wrote
        loader.absent.clear();
        loader.occupied = self.occupied();
        let done = work(&mut loader, &mut |path| self.ask(Request::Load(path.into())).ok());
        // what went into the program's memory: only that is taken back
        let mut placed = Vec::new();
        let done = done.map_err(error_code).and_then(|done| {
            self.place_loaded(&mut loader, modules, &mut placed).ok_or(NO_MEMORY)?;
            Ok(done)
        });
        if done.is_err() {
            for (base, size) in placed {
                self.release(BASE + base as u64, (size as u64).div_ceil(PAGE));
            }
            for slot in loader.modules.iter().skip(modules).map(|m| m.tls).collect::<Vec<_>>() {
                if let Some(slot) = slot {
                    self.drop_tls(|extra| extra.slot == slot);
                    if let Some(w) = self.win32.as_mut() {
                        w.tls[slot] = None;
                    }
                }
            }
            loader.rollback(modules, order);
        }
        // stubs of missing functions that were made: they are in the memory also if the DLL that wanted them is not
        let code = &loader.stubs.code[loader.placed..];
        if self.copy_in(BASE + STUBS + loader.placed as u64, code, false, true).is_ok() {
            loader.placed = loader.stubs.code.len();
        }
        self.win32.as_mut().ok_or(NO_MODULE)?.loader = loader;
        done
    }

    /// The ranges among the DLLs that have memory already.
    fn occupied(&mut self) -> Vec<(u64, u64)> {
        let mut ranges: Vec<(u64, u64)> = Vec::new();
        for page in (dlls::AREA.start..dlls::AREA.end).step_by(PAGE as usize) {
            if self.mapped(BASE + page).is_some() {
                match ranges.last_mut() {
                    Some(last) if last.1 == page => last.1 += PAGE,
                    _ => ranges.push((page, page + PAGE)),
                }
            }
        }
        ranges
    }

    /// The images of the modules from number `first` on go into the program's memory, with their thread local storage.
    fn place_loaded(&mut self, loader: &mut Loader, first: usize, placed: &mut Vec<(u32, u32)>) -> Option<()> {
        for (base, mut image) in core::mem::take(&mut loader.images) {
            // the program may have put something of its own there
            if !self.vacant(BASE + base as u64, (image.data.len() as u64).div_ceil(PAGE)) {
                return None;
            }
            let slot = start::tls_template(&mut self.win32.as_mut()?.tls, &mut image).ok()?;
            let index = loader.index(base).filter(|&i| i >= first)?;
            loader.modules[index].tls = slot;
            placed.push((base, loader.modules[index].size));
            self.place_image(&image).ok()?;
            if let Some(slot) = slot {
                self.add_tls(slot)?;
            }
        }
        Some(())
    }

    /// The files a `LoadLibrary` of `name` may mean, and whether `name` is a path.
    fn library_files(&mut self, name: &str, folders: &[String]) -> (Vec<String>, bool) {
        let stem = stem(name);
        let file = file_name(name, &stem);
        let by_path = name.contains(['/', '\\', ':']);
        if !by_path {
            let mut list = candidates(folders, &file, &stem, false);
            list.push(self.user_path(&file, true));
            return (list, false);
        }
        let folder = &name[..name.rfind(['/', '\\', ':']).map_or(0, |end| end + 1)];
        let whole = format!("{folder}{file}");
        let mut list = Vec::new();
        if !is_absolute(&whole) {
            list.extend(folders.iter().map(|f| self.dos_path(&format!("{f}{whole}"), true)));
        }
        list.push(self.user_path(&whole, true));
        (list, true)
    }

    /// `LoadLibraryEx(name, _, flags)`: the module's handle or a Windows error code.
    fn load_library32(&mut self, name: &str, flags: u32) -> Result<u32, u32> {
        let both = flags & ALTERED_PATH != 0 && flags & SEARCH != 0;
        if name.is_empty() || flags & DLL_LOAD_DIR != 0 && !is_absolute(name) || both {
            return Err(INVALID);
        }
        // a load as data must not run code, and there is nothing here that reads such a module
        if flags & AS_DATA != 0 {
            return Err(NOT_SUPPORTED);
        }
        let stem = stem(name);
        let exe = self.exe.clone();
        let image = self.win32.as_ref().ok_or(NO_MODULE)?.image;
        if is_program(self, &exe, name) {
            return Ok(image);
        }
        let by_path = name.contains(['/', '\\', ':']);
        if is_kernel(&stem) {
            return Ok(KERNEL);
        }
        if is_system(&stem) {
            return Err(NO_MODULE);
        }
        let loader = &self.win32.as_ref().ok_or(NO_MODULE)?.loader;
        if !by_path && let Some(i) = loader.find(&stem) {
            return Ok(loader.modules[i].base);
        }
        if stem.starts_with('.') || stem.contains(':') || stem.is_empty() {
            return Err(NO_MODULE);
        }
        let search = flags & SEARCH;
        let mut folders = loader.folders.clone();
        if search & (APPLICATION_DIR | DEFAULT_DIRS) == 0 && search != 0 {
            folders.clear();
        }
        if flags & (ALTERED_PATH | DLL_LOAD_DIR) != 0 && is_absolute(name) {
            let folder = &name[..name.rfind(['/', '\\']).map_or(0, |end| end + 1)];
            folders.insert(0, self.dos_path(folder, true));
        }
        let no_installed = search != 0 && search & (SYSTEM32 | DEFAULT_DIRS) == 0;
        let (mut list, by_path) = self.library_files(name, &folders);
        if search != 0 {
            // neither the current folder nor the installed Windows unless a flag names it
            if !by_path {
                list = candidates(&folders, &file_name(name, &stem), &stem, no_installed);
            } else if !is_absolute(name) {
                list.pop();
            }
        }
        if by_path && stem == "dsound" && winapi::installed_dsound(name) {
            list = alloc::vec![String::from(DSOUND_PATH)];
        }
        if by_path {
            // the file that is loaded already
            let install = self.installation().clone();
            let lower = |path: &str| install.windows_name(path).to_lowercase();
            let wanted: Vec<String> = list.iter().map(|p| lower(p)).collect();
            let loader = &self.win32.as_ref().ok_or(NO_MODULE)?.loader;
            let loaded = loader.modules.iter().find(|m| !m.dying && wanted.contains(&lower(&m.path)));
            if let Some(m) = loaded {
                return Ok(m.base);
            }
        }
        let found = self.with_loader(|loader, fetch| {
            let own = core::mem::replace(&mut loader.folders, folders);
            loader.no_installed = no_installed;
            let found = loader.load(&stem, &list, 0, fetch);
            (loader.folders, loader.no_installed) = (own, false);
            found.map(|index| index.map(|i| loader.modules[i].base))
        })?;
        found.ok_or(NO_MODULE)
    }

    /// The name `GetProcAddress` asks for: it is not translated, a number is no address.
    fn function_name(&mut self, name: u64) -> Option<String> {
        match name {
            number @ 0..0x1_0000 => Some(format!("#{number}")),
            at => self.path(BASE + at).filter(|n| !n.starts_with('#')),
        }
    }

    /// `GetProcAddress` without the loader lock: the address (0 if there is none), or `LOCKED` for a forwarder.
    fn procedure32(&mut self, base: u32, name: u64) -> u32 {
        let function = self.function_name(name);
        let found = function.and_then(|function| {
            let loader = &self.win32.as_ref()?.loader;
            let mut base = base;
            if base == KERNEL {
                if !dlls::EXCEPTIONS.contains(&function.as_str()) {
                    return Stubs::function("kernel32", &function);
                }
                base = loader.modules[loader.find(dlls::OWN)?].base;
            }
            match loader.export_of(loader.index(base)?, &function)? {
                Ok(address) => Some(address),
                Err(_) => Some(LOCKED),
            }
        });
        if found.is_none() {
            self.set_error(NO_FUNCTION);
        }
        found.unwrap_or(0)
    }

    /// `GetProcAddress(module, name)` of a forwarded export, under the loader lock: what it loads is initialized
    /// before the address is returned. `esp` is the program's stack with the two arguments.
    pub(super) fn procedure_locked(&mut self, esp: u64) -> u64 {
        let (base, name) = (self.peek32(BASE + esp + 4), self.peek32(BASE + esp + 8) as u64);
        let function = self.function_name(name);
        let found = function.map(|function| {
            self.with_loader(|loader, fetch| match loader.index(base) {
                Some(i) => loader.export(i, &function, fetch),
                None => Ok(0),
            })
        });
        let address = found.and_then(Result::ok).unwrap_or(0);
        let Some(w) = self.win32.as_mut() else { return 0 };
        let error = if address == 0 { NO_FUNCTION } else { 0 };
        let new = w.loader.modules.iter().find(|m| !m.queued).map(|m| m.base);
        match new {
            Some(root) if w.begin_load(root) => {
                if let Some(i) = w.loader.index(root) {
                    // what a forwarder needs is held by the DLL that has it, not by the program
                    w.loader.modules[i].refs -= 1;
                }
                w.answer_with(address, error);
            }
            _ => {
                w.begin_answer(address, error);
            }
        }
        0
    }

    /// Lists the calls of `FreeLibrary(module)`.
    fn free_library32(&mut self, base: u32) {
        let image = self.win32.as_ref().map_or(0, |w| w.image);
        let held = base == KERNEL || base == image;
        let Some(w) = self.win32.as_mut() else { return };
        let done = if held { w.begin_answer(1, 0) } else { w.begin_free(base) };
        if !done {
            w.begin_answer(0, NO_MODULE);
        }
    }
}

/// The answer to `name`, or None if it loads nothing. `args` hold the kernel's addresses already. What it answers
/// reaches the program through the list it makes here.
pub(super) fn call(p: &mut Process, name: &str, args: &[u64; 8]) -> Option<u64> {
    match name {
        "LoadLibraryA" | "LoadLibraryW" | "LoadLibraryExA" | "LoadLibraryExW" => {
            let flags = if name.contains("Ex") { args[2] as u32 } else { 0 };
            let text = if name.ends_with('W') { p.wide(args[0], 1024) } else { p.path(args[0]) };
            // the second argument of the Ex form is reserved
            let reserved = name.contains("Ex") && args[1] != 0;
            let text = text.filter(|_| !reserved).ok_or(INVALID);
            let found = text.and_then(|text| p.load_library32(&text, flags));
            let w = p.win32.as_mut()?;
            match found {
                // the program and KERNEL32 are no DLLs with calls
                Ok(base) if w.loader.index(base).is_some() => w.begin_load(base),
                Ok(base) => w.begin_answer(base, 0),
                Err(error) => w.begin_answer(0, error),
            };
        }
        "GetProcAddress" => return Some(p.procedure32(args[0] as u32, args[1]) as u64),
        "FreeLibrary" | "FreeLibraryAndExitThread" => p.free_library32(args[0] as u32),
        "DisableThreadLibraryCalls" => {
            let base = args[0] as u32;
            let loader = &mut p.win32.as_mut()?.loader;
            let index = loader.index(base);
            if let Some(i) = index {
                loader.modules[i].quiet = true;
            }
            return Some(index.is_some() as u64);
        }
        _ => return None,
    }
    Some(0)
}
