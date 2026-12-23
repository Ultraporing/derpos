//! The DLLs of a 32 bit program: its own, from its folder, and the C runtimes of the installed Windows (SysWOW64).
//! Every file is hostile: their number, their size and the chains of forwarders between them are bounded.

use super::image::{self, Budget, Image, Target};
use super::stubs::Stubs;
use super::*;
use crate::process::winapi::modulenames::{RUNTIME_DLLS, SYSTEM_DLLS};
use alloc::collections::BTreeSet;
use alloc::format;

/// Where DLLs are placed: past every place of a program, below the thread local storage and the stubs.
const AREA: core::ops::Range<u64> = 0x3000_0000..0x3E00_0000;
const MODULES: usize = 64;
/// DLLs needing DLLs: deeper ones are not loaded.
const DEPTH: u32 = 8;
/// The longest chain of forwarded exports.
const FORWARDS: u32 = 8;
/// The most names of missing DLL files that are remembered.
const ABSENT: usize = 1024;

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
    absent: BTreeSet<String>,
    budget: Budget,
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
    let lower = name.to_ascii_lowercase();
    if lower.strip_suffix(".dll").unwrap_or(&lower) != stem {
        // an API set of the C runtime
        format!("{stem}.dll")
    } else if name.contains('.') {
        String::from(name)
    } else {
        format!("{name}.dll")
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
        let (stubs, next, budget) = (Stubs::new(), AREA.start, Budget::default());
        Loader { modules, images, order, stubs, fetch, folder, next, absent, budget }
    }

    /// The address of the function `name` (`#n`: by number) of the module `dll`; a stub that ends the program when it
    /// is called if there is none.
    pub(super) fn resolve(&mut self, dll: &str, name: &str, depth: u32) -> Result<u32, &'static str> {
        let (mut dll, mut name) = (String::from(dll), String::from(name));
        for hop in 0..=FORWARDS {
            let stem = stem(&dll);
            let index = match is_system(&stem) {
                true => None,
                false => self.load(&stem, &file_name(&dll, &stem), depth + hop)?,
            };
            let Some(index) = index else {
                return match Stubs::function(&stem, &name) {
                    Some(address) => Ok(address),
                    None => self.stubs.missing(&stem, &name),
                };
            };
            let module = &self.modules[index];
            let found = module.exports.binary_search_by(|e| e.name.cmp(&name)).ok();
            match found.map(|at| &module.exports[at].target) {
                Some(Target::Rva(rva)) => return Ok(module.base + rva),
                Some(Target::Forward(to)) if hop < FORWARDS => match to.rsplit_once('.') {
                    // a forwarder names its module without the extension, which may hold dots itself
                    Some((to_dll, to_name)) => (dll, name) = (format!("{to_dll}.dll"), String::from(to_name)),
                    None => return self.stubs.missing(&stem, &name),
                },
                _ => return self.stubs.missing(&stem, &name),
            }
        }
        self.stubs.missing(&stem(&dll), &name)
    }

    /// The module of a DLL file, loaded now if it is not yet; None if there is no such file.
    fn load(&mut self, stem: &str, file: &str, depth: u32) -> Result<Option<usize>, &'static str> {
        if let Some(index) = self.modules.iter().position(|m| m.stem == stem) {
            return Ok(Some(index));
        }
        let plain = !stem.is_empty() && !stem.starts_with('.') && !stem.contains(':');
        if !plain || depth > DEPTH || self.modules.len() >= MODULES || self.absent.contains(stem) {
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
            if self.absent.len() < ABSENT {
                self.absent.insert(String::from(stem));
            }
            return Ok(None);
        };
        let mut image = image::load_dll(&file, self.next as u32, &mut self.budget)?;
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
