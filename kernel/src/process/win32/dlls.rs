//! The DLLs of a 32 bit program: its own, from its folder, and the C runtimes of the installed Windows (SysWOW64).
//! Every file is hostile: their number, their size and the chains of forwarders between them are bounded.

use super::image::{self, Image, Target};
use super::stubs::Stubs;
use super::*;
use crate::process::winapi::modulenames::{RUNTIME_DLLS, SYSTEM_DLLS};
use alloc::format;

/// Where DLLs are placed: past every place of a program, below the thread local storage and the stubs.
const AREA: core::ops::Range<u64> = 0x3000_0000..0x3E00_0000;
const MODULES: usize = 64;
/// DLLs needing DLLs, forwarders included.
const DEPTH: u32 = 8;

pub(super) type Fetch<'a> = &'a mut dyn FnMut(&str) -> Option<Vec<u8>>;

/// A DLL that is loaded.
pub(super) struct Module {
    pub stem: String,
    pub path: String,
    pub base: u32,
    pub size: u32,
    /// Sorted by name.
    pub exports: Vec<image::Export>,
}

pub(super) struct Loader<'a> {
    pub modules: Vec<Module>,
    /// Of the modules, in the same order.
    pub images: Vec<Image>,
    /// The order of initialization: what a DLL needs comes before it.
    pub order: Vec<usize>,
    pub stubs: Stubs,
    fetch: Fetch<'a>,
    folder: String,
    next: u64,
    absent: Vec<String>,
}

/// The name of a module without folder and extension; the C runtime's API sets are all one file.
pub(super) fn stem(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name).to_ascii_lowercase();
    if name.starts_with("api-ms-win-crt-") {
        return String::from("ucrtbase");
    }
    String::from(name.strip_suffix(".dll").unwrap_or(&name))
}

/// The file of the module `name`, whose stem is `stem`.
fn file_name(name: &str, stem: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    match name.to_ascii_lowercase() {
        lower if lower == stem => format!("{name}.dll"),
        lower if lower.strip_suffix(".dll") == Some(stem) => String::from(name),
        _ => format!("{stem}.dll"),
    }
}

/// The modules whose functions DerpOS's stubs are.
pub(super) fn is_kernel(stem: &str) -> bool {
    matches!(stem, "kernel32" | "kernelbase") || stem.starts_with("api-ms-win-core-")
}

/// Part of Windows: never a file, whatever lies beside the program.
fn is_system(stem: &str) -> bool {
    SYSTEM_DLLS.contains(&stem) || stem.starts_with("api-ms-")
}

impl<'a> Loader<'a> {
    pub(super) fn new(program: &str, fetch: Fetch<'a>) -> Loader<'a> {
        let folder = String::from(program.rfind(['/', '\\']).map_or("", |end| &program[..=end]));
        let (modules, images, order, absent) = Default::default();
        Loader { modules, images, order, stubs: Stubs::new(), fetch, folder, next: AREA.start, absent }
    }

    /// The address of the function `name` (`#n`: by number) of the module `dll`; a stub that ends the program when it
    /// is called if there is none.
    pub(super) fn resolve(&mut self, dll: &str, name: &str, depth: u32) -> Result<u32, &'static str> {
        let stem = stem(dll);
        if !is_system(&stem) && depth <= DEPTH {
            if let Some(index) = self.load(&stem, &file_name(dll, &stem), depth)? {
                let module = &self.modules[index];
                let found = module.exports.binary_search_by(|e| e.name.as_str().cmp(name)).ok();
                return match found.map(|at| module.exports[at].target.clone()) {
                    Some(Target::Rva(rva)) => Ok(module.base + rva),
                    Some(Target::Forward(to)) => match to.rsplit_once('.') {
                        Some((dll, name)) => self.resolve(dll, name, depth + 1),
                        None => self.stubs.missing(&stem, name),
                    },
                    None => self.stubs.missing(&stem, name),
                };
            }
        }
        match Stubs::function(&stem, name) {
            Some(address) => Ok(address),
            None => self.stubs.missing(&stem, name),
        }
    }

    /// The module of a DLL file, loaded now if it is not yet; None if there is no such file.
    fn load(&mut self, stem: &str, file: &str, depth: u32) -> Result<Option<usize>, &'static str> {
        if let Some(index) = self.modules.iter().position(|m| m.stem == stem) {
            return Ok(Some(index));
        }
        let plain = !stem.is_empty() && !stem.starts_with('.') && !stem.contains(':');
        if !plain
            || self.modules.len() >= MODULES
            || self.absent.len() >= MODULES
            || self.absent.iter().any(|a| a == stem)
        {
            return Ok(None);
        }
        // the name as the import has it: a volume may tell upper case from lower case
        let beside = format!("{}{file}", self.folder);
        let installed = format!("/@syswow64/{stem}.dll");
        let candidates = match stem {
            // a copy planted beside a program must not replace the system's two C runtimes
            "msvcrt" | "ucrtbase" => [Some(installed), Some(beside)],
            _ if RUNTIME_DLLS.contains(&stem) => [Some(beside), Some(installed)],
            _ => [Some(beside), None],
        };
        let found = candidates.into_iter().flatten().find_map(|path| (self.fetch)(&path).map(|file| (path, file)));
        let Some((path, file)) = found else {
            self.absent.push(String::from(stem));
            return Ok(None);
        };
        let mut image = image::load_dll(&file, self.next as u32)?;
        let size = image.data.len() as u64;
        let next = self.next + size.next_multiple_of(0x1_0000);
        if next > AREA.end {
            return Err("the DLLs of the program are too big");
        }
        self.next = next;
        let exports = core::mem::take(&mut image.exports);
        let imports = core::mem::take(&mut image.imports);
        let module = Module { stem: String::from(stem), path, base: image.base, size: size as u32, exports };
        // listed before what it needs is loaded: DLLs may need each other
        let index = self.modules.len();
        self.modules.push(module);
        self.images.push(image);
        for import in &imports {
            let address = self.resolve(&import.dll, &import.name, depth + 1)?;
            let slot = import.slot as usize;
            self.images[index].data[slot..slot + 4].copy_from_slice(&address.to_le_bytes());
        }
        self.order.push(index);
        Ok(Some(index))
    }
}
