//! `LoadLibrary`, `GetProcAddress` and `FreeLibrary` of a running 32 bit program. Their stubs lead to code (`start.rs`)
//! that takes the loader lock, calls here, makes the calls that were listed (`notify.rs`) and returns their result.

use super::dlls::{Loader, candidates, file_name, is_kernel, is_system, stem};
use super::modules::{KERNEL, is_program};
use super::stubs::Stubs;
use super::*;
use crate::process::Request;
use alloc::format;

/// ERROR_NOT_ENOUGH_MEMORY, ERROR_INVALID_PARAMETER, ERROR_MOD_NOT_FOUND, ERROR_PROC_NOT_FOUND,
/// ERROR_BAD_EXE_FORMAT
const NO_MEMORY: u32 = 8;
const INVALID: u32 = 87;
const NO_MODULE: u32 = 126;
const NO_FUNCTION: u32 = 127;
const BAD_FORMAT: u32 = 193;
/// LOAD_WITH_ALTERED_SEARCH_PATH and LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
const ALTERED_PATH: u32 = 8;
const DLL_LOAD_DIR: u32 = 0x100;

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
        let done = work(&mut loader, &mut |path| self.ask(Request::Load(path.into())).ok());
        let done = done.map_err(|_| BAD_FORMAT).and_then(|done| {
            self.place_loaded(&mut loader, modules).ok_or(NO_MEMORY)?;
            Ok(done)
        });
        if done.is_err() {
            let added: Vec<_> = loader.modules.iter().skip(modules).map(|m| (m.base, m.size, m.tls)).collect();
            for (base, size, slot) in added {
                self.release(BASE + base as u64, (size as u64).div_ceil(PAGE));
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

    /// The images of the modules from number `first` on go into the program's memory, with their thread local storage.
    fn place_loaded(&mut self, loader: &mut Loader, first: usize) -> Option<()> {
        for (base, mut image) in core::mem::take(&mut loader.images) {
            // the program may have put something of its own there
            if !self.vacant(BASE + base as u64, (image.data.len() as u64).div_ceil(PAGE)) {
                // not to be released with the module: it is not the loader's
                let index = loader.index(base)?;
                loader.modules[index].size = 0;
                return None;
            }
            let slot = start::tls_template(&mut self.win32.as_mut()?.tls, &mut image).ok()?;
            let index = loader.index(base).filter(|&i| i >= first)?;
            loader.modules[index].tls = slot;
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
            let mut list = candidates(folders, &file, &stem);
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
        if name.is_empty() || flags & DLL_LOAD_DIR != 0 && !is_absolute(name) {
            return Err(INVALID);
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
        let mut folders = loader.folders.clone();
        if flags & (ALTERED_PATH | DLL_LOAD_DIR) != 0 && is_absolute(name) {
            let folder = &name[..name.rfind(['/', '\\']).map_or(0, |end| end + 1)];
            folders.insert(0, self.dos_path(folder, true));
        }
        let (list, by_path) = self.library_files(name, &folders);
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
            let found = loader.load(&stem, &list, 0, fetch);
            loader.folders = own;
            found.map(|index| index.map(|i| loader.modules[i].base))
        })?;
        found.ok_or(NO_MODULE)
    }

    /// `GetProcAddress(module, name or number)`: the name is not translated, a number is no address.
    fn procedure32(&mut self, base: u32, name: u64) -> u32 {
        let function = match name {
            number @ 0..0x1_0000 => Some(format!("#{number}")),
            at => self.path(BASE + at).filter(|n| !n.starts_with('#')),
        };
        let Some(function) = function else { return 0 };
        if base == KERNEL {
            return Stubs::function("kernel32", &function).unwrap_or(0);
        }
        let found = self.with_loader(|loader, fetch| match loader.index(base) {
            Some(i) if !loader.modules[i].dying => loader.export(i, &function, fetch),
            _ => Ok(0),
        });
        found.unwrap_or(0)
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
            let found = text.ok_or(INVALID).and_then(|text| p.load_library32(&text, flags));
            let w = p.win32.as_mut()?;
            match found {
                // the program and KERNEL32 are no DLLs with calls
                Ok(base) if w.loader.index(base).is_some() => w.begin_load(base),
                Ok(base) => w.begin_answer(base, 0),
                Err(error) => w.begin_answer(0, error),
            };
        }
        "GetProcAddress" => {
            let address = p.procedure32(args[0] as u32, args[1]);
            // what a forwarder loaded is initialized first
            let w = p.win32.as_mut()?;
            let error = if address == 0 { NO_FUNCTION } else { 0 };
            let forwarded = w.loader.modules.iter().find(|m| !m.queued).map(|m| m.base);
            match forwarded {
                Some(base) if w.begin_load(base) => {
                    if let Some(i) = w.loader.index(base) {
                        // what a forwarder needs is held by the DLL that has it, not by the program
                        w.loader.modules[i].refs -= 1;
                    }
                    w.answer_with(address, error);
                }
                _ => {
                    w.begin_answer(address, error);
                }
            }
        }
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
