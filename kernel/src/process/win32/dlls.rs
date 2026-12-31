//! The DLLs of a 32 bit program: its own, from its folder, and the C runtimes of the installed Windows (SysWOW64).
//! Every file is hostile: their number, their size and the chains of forwarders between them are bounded.

use super::image::{self, Budget, Image, Target};
use super::stubs::Stubs;
use super::*;
use crate::process::winapi::modulenames::{RUNTIME_DLLS, SYSTEM_DLLS};
use alloc::collections::BTreeSet;
use alloc::format;

/// Where DLLs are placed: past every place of a program, below the thread local storage and the stubs.
pub(super) const AREA: core::ops::Range<u64> = 0x3000_0000..0x3E00_0000;
const MODULES: usize = 64;
/// DLLs needing DLLs: deeper ones are not loaded.
const DEPTH: u32 = 8;
/// The longest chain of forwarded exports.
const FORWARDS: u32 = 8;
/// The most names of missing DLL files that are remembered.
const ABSENT: usize = 1024;

const BIG: &str = "the DLLs of the program are too big";

/// `userland/windows/winbase` built for 32 bit programs, and its name.
static DERPBASE32: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/derpbase32.dll"));
pub(super) const OWN: &str = "derpbase32";
/// `userland/windows/dsound`: for programs without a `dsound.dll` of their own.
static DSOUND32: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dsound32.dll"));
pub(super) const DSOUND_PATH: &str = "/@windows/dsound32.dll";
/// The functions of USER32 that run in the program, from that DLL.
const IN_PROGRAM: &[&str] = &[
    "MessageBoxA",
    "MessageBoxW",
    "MessageBoxExA",
    "MessageBoxExW",
    "TrackPopupMenu",
    "TrackPopupMenuEx",
    "DialogBoxParamW",
    "DialogBoxIndirectParamW",
    "CreateDialogParamW",
    "CreateDialogIndirectParamW",
    "EndDialog",
    "IsDialogMessageW",
    "SetDlgItemTextW",
    "GetDlgItemTextW",
    "SetDlgItemInt",
    "GetDlgItemInt",
    "LoadMenuW",
    "LoadMenuIndirectW",
    "CreateAcceleratorTableW",
    "CreateAcceleratorTableA",
    "DestroyAcceleratorTable",
    "LoadAcceleratorsW",
    "LoadAcceleratorsA",
    "TranslateAcceleratorW",
    "TranslateAcceleratorA",
];

/// Structured exception handling, of KERNEL32 and NTDLL, which runs in the program too.
pub(super) const EXCEPTIONS: &[&str] = &[
    "RaiseException",
    "GetXStateFeaturesMask",
    "SetXStateFeaturesMask",
    "LocateXStateFeature",
    "InitializeContext",
    "InitializeContext2",
    "CopyContext",
    "RtlRaiseException",
    "RtlUnwind",
    "SetUnhandledExceptionFilter",
    "UnhandledExceptionFilter",
    "AddVectoredExceptionHandler",
    "RemoveVectoredExceptionHandler",
    "AddVectoredContinueHandler",
    "RemoveVectoredContinueHandler",
];

/// Sends a function that runs in the program to DerpOS's DLL.
fn redirect(dll: &mut String, name: &str) {
    let stem = stem(dll);
    if stem == "user32" && IN_PROGRAM.contains(&name)
        || (is_kernel(&stem) || stem == "ntdll") && EXCEPTIONS.contains(&name)
    {
        *dll = String::from(OWN);
    }
}

/// The name behind the decoration a 32 bit compiler gives a function it imports (`_name@bytes`).
fn undecorated(name: &str) -> &str {
    let name = name.strip_prefix('_').unwrap_or(name);
    name.split_once('@').map_or(name, |(bare, _)| bare)
}

pub(super) type Fetch<'a> = &'a mut dyn FnMut(&str) -> Option<Vec<u8>>;

/// A DLL that is loaded.
pub(super) struct Module {
    pub stem: String,
    pub path: String,
    pub base: u32,
    pub size: u32,
    /// Sorted by name.
    pub exports: Vec<image::Export>,
    /// `DllMain`, 0 if there is none, and the TLS callbacks.
    pub entry: u32,
    pub callbacks: Vec<u32>,
    /// The bases of the DLLs it imports from or forwards to.
    pub needs: Vec<u32>,
    /// How often the program asked for it with `LoadLibrary`, and whether it came with the program and stays.
    pub refs: u32,
    pub pinned: bool,
    /// Its attach calls are listed, one of them was made, it hears of no threads, it is on its way out.
    pub queued: bool,
    pub started: bool,
    pub quiet: bool,
    pub dying: bool,
    /// Its place in the thread local storage array.
    pub tls: Option<usize>,
    /// What it took of the budget for names and exports.
    pub cost: (usize, usize),
}

#[derive(Default)]
pub(super) struct Loader {
    pub modules: Vec<Module>,
    /// What is loaded but not yet in the program's memory, by base.
    pub images: Vec<(u32, Image)>,
    /// The bases in the order of initialization: what a DLL needs comes before it.
    pub order: Vec<u32>,
    pub stubs: Stubs,
    /// How much of the stubs' code is in the program's memory.
    pub placed: usize,
    /// Where what a DLL needs is looked for, with their separators; `no_installed` leaves out the installed Windows.
    pub folders: Vec<String>,
    pub no_installed: bool,
    /// Ranges among the DLLs that the program has memory of its own in.
    pub occupied: Vec<(u64, u64)>,
    pub absent: BTreeSet<String>,
    pub budget: Budget,
}

/// The name of a module without folder and extension; the C runtime's API sets are all one file.
pub(super) fn stem(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name).to_ascii_lowercase();
    if name.starts_with("api-ms-win-crt-") {
        return String::from("ucrtbase");
    }
    let name = name.strip_suffix('.').unwrap_or(&name);
    String::from(name.strip_suffix(".dll").unwrap_or(name))
}

/// The file of the module `name`, whose stem is `stem`: `.dll` if it has no extension, a dot at the end stands for
/// "none".
pub(super) fn file_name(name: &str, stem: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("api-ms-win-crt-") {
        format!("{stem}.dll")
    } else if let Some(bare) = name.strip_suffix('.') {
        String::from(bare)
    } else if name.contains('.') && (lower.ends_with(".dll") || lower.strip_suffix(".dll").unwrap_or(&lower) == stem) {
        String::from(name)
    } else {
        format!("{name}.dll")
    }
}

/// The names that stand for KERNEL32 (USER32 and GDI32, whose functions have stubs too, are only known by their names).
pub(super) fn is_kernel(stem: &str) -> bool {
    matches!(stem, "kernel32" | "kernelbase") || stem.starts_with("api-ms-win-core-")
}

/// Part of Windows: never a file, whatever lies beside the program.
pub(super) fn is_system(stem: &str) -> bool {
    SYSTEM_DLLS.contains(&stem) || stem.starts_with("api-ms-")
}

/// The files the module `stem` may be, in the order of the search.
pub(super) fn candidates(folders: &[String], file: &str, stem: &str, no_installed: bool) -> Vec<String> {
    let installed = format!("/@syswow64/{stem}.dll");
    // the name as the import has it: a volume may tell upper case from lower case
    let mut list: Vec<String> = folders.iter().map(|folder| format!("{folder}{file}")).collect();
    match stem {
        // a copy planted beside a program must not replace the system's two C runtimes
        "msvcrt" | "ucrtbase" => list.insert(0, installed),
        _ if RUNTIME_DLLS.contains(&stem) && !no_installed => list.push(installed),
        // after the program's own file; a path never ends here (`load.rs`)
        "dsound" => list.push(String::from(DSOUND_PATH)),
        _ => {}
    }
    list
}

impl Loader {
    pub(super) fn new(program: &str) -> Loader {
        let folder = String::from(program.rfind(['/', '\\']).map_or("", |end| &program[..=end]));
        Loader { stubs: Stubs::new(), folders: alloc::vec![folder], ..Loader::default() }
    }

    /// The module of this stem that is not on its way out.
    pub(super) fn find(&self, stem: &str) -> Option<usize> {
        self.modules.iter().position(|m| m.stem == stem && !m.dying)
    }

    pub(super) fn index(&self, base: u32) -> Option<usize> {
        self.modules.iter().position(|m| m.base == base)
    }

    fn need(&mut self, by: Option<usize>, target: usize) {
        let base = self.modules[target].base;
        if let Some(m) = by.filter(|&i| i != target).map(|i| &mut self.modules[i])
            && !m.needs.contains(&base)
        {
            m.needs.push(base);
        }
    }

    /// The module of `dll`, loaded now if it is not yet; None if it is the system's or there is no file of it.
    fn module(&mut self, dll: &str, depth: u32, fetch: Fetch<'_>) -> Result<Option<usize>, &'static str> {
        let stem = stem(dll);
        if is_system(&stem) {
            return Ok(None);
        }
        if let Some(index) = self.find(&stem) {
            return Ok(Some(index));
        }
        let plain = !stem.is_empty() && !stem.starts_with('.') && !stem.contains(':');
        // at a limit nothing is known about the file: it is not remembered as absent
        if !plain || self.absent.contains(&stem) || self.full(&stem, depth) {
            return Ok(None);
        }
        let list = candidates(&self.folders, &file_name(dll, &stem), &stem, self.no_installed);
        let found = self.load(&stem, &list, depth, fetch)?;
        if found.is_none() && self.absent.len() < ABSENT {
            self.absent.insert(stem);
        }
        Ok(found)
    }

    /// The address of the function `name` (`#n`: by number) of the module `dll`, which the module number `by` needs;
    /// a stub that ends the program when it is called if there is none.
    pub(super) fn resolve(
        &mut self,
        dll: &str,
        name: &str,
        depth: u32,
        by: Option<usize>,
        fetch: Fetch<'_>,
    ) -> Result<u32, &'static str> {
        let (mut dll, mut name) = (String::from(dll), String::from(name));
        for hop in 0..=FORWARDS {
            // an import as well as a forwarder may name such a function of user32
            redirect(&mut dll, &name);
            let stem = stem(&dll);
            let Some(index) = self.module(&dll, depth + hop, &mut *fetch)? else {
                return match Stubs::function(&stem, &name) {
                    Some(address) => Ok(address),
                    None => self.stubs.missing(&stem, &name),
                };
            };
            self.need(by, index);
            match self.export_of(index, &name) {
                Some(Ok(address)) => return Ok(address),
                Some(Err((to_dll, to_name))) if hop < FORWARDS => (dll, name) = (to_dll, to_name),
                _ => return self.stubs.missing(&stem, &name),
            }
        }
        self.stubs.missing(&stem(&dll), &name)
    }

    /// The export `name` of module number `index`: its address, or the DLL and name it is forwarded to.
    pub(super) fn export_of(&self, index: usize, name: &str) -> Option<Result<u32, (String, String)>> {
        let module = &self.modules[index];
        let at = module.exports.binary_search_by(|e| e.name.as_str().cmp(name)).ok()?;
        match &module.exports[at].target {
            Target::Rva(rva) => Some(Ok(module.base + rva)),
            // a forwarder names its module without the extension, which may hold dots itself
            Target::Forward(to) => to.rsplit_once('.').map(|(d, n)| Err((format!("{d}.dll"), String::from(n)))),
        }
    }

    /// `GetProcAddress` of module number `index`; a forwarder loads its DLL, as on Windows.
    pub(super) fn export(&mut self, mut index: usize, name: &str, fetch: Fetch<'_>) -> Result<u32, &'static str> {
        let mut name = String::from(name);
        for _ in 0..=FORWARDS {
            match self.export_of(index, &name) {
                Some(Ok(address)) => return Ok(address),
                Some(Err((mut dll, function))) => {
                    redirect(&mut dll, &function);
                    let Some(target) = self.module(&dll, 1, &mut *fetch)? else {
                        return Ok(Stubs::function(&stem(&dll), &function).unwrap_or(0));
                    };
                    self.need(Some(index), target);
                    (index, name) = (target, function);
                }
                None => return Ok(0),
            }
        }
        Ok(0)
    }

    /// Whether the limits of the program's DLLs keep `stem` out; DerpOS's own DLL is not one of them.
    fn full(&self, stem: &str, depth: u32) -> bool {
        let theirs = self.modules.iter().filter(|m| m.stem != OWN).count();
        stem != OWN && (depth > DEPTH || theirs >= MODULES)
    }

    /// Room for `size` bytes among the DLLs: the lowest that is free.
    fn room(&self, size: u64) -> Option<u64> {
        let mut used: Vec<(u64, u64)> =
            self.modules.iter().map(|m| (m.base as u64, m.base as u64 + m.size as u64)).collect();
        used.extend_from_slice(&self.occupied);
        used.sort_unstable();
        let mut at = AREA.start;
        for (start, end) in used {
            if at + size <= start {
                break;
            }
            at = at.max(end.next_multiple_of(0x1_0000));
        }
        (at + size <= AREA.end).then_some(at)
    }

    /// Loads the first of the files that is there as the module `stem`; None if there is none.
    pub(super) fn load(
        &mut self,
        stem: &str,
        list: &[String],
        depth: u32,
        fetch: Fetch<'_>,
    ) -> Result<Option<usize>, &'static str> {
        if self.full(stem, depth) {
            return Err(BIG);
        }
        // DerpOS's own DLL is never a file of the volume
        let found = match stem {
            OWN => Some((String::from("/@windows/derpbase32.dll"), DERPBASE32.to_vec())),
            _ => list.iter().find_map(|path| match path.as_str() {
                DSOUND_PATH => Some((path.clone(), DSOUND32.to_vec())),
                _ => fetch(path).map(|file| (path.clone(), file)),
            }),
        };
        let Some((path, file)) = found else { return Ok(None) };
        // the size only chooses the place: the file is checked as it is loaded
        let size = image::size_of(&file)
            .filter(|&s| s <= image::IMAGE_LIMIT.min(crate::mem::spare() as u64))
            .ok_or("not a PE32 DLL")?;
        let base = self.room(size).ok_or(BIG)?;
        let before = (self.budget.exports, self.budget.names);
        // a file that is refused takes nothing of the budget
        let mut image = image::load_dll(&file, base as u32, &mut self.budget)
            .inspect_err(|_| (self.budget.exports, self.budget.names) = before)?;
        drop(file);
        let exports = core::mem::take(&mut image.exports);
        let imports = core::mem::take(&mut image.imports);
        let own = stem == OWN || path == DSOUND_PATH;
        let module = Module {
            stem: String::from(stem),
            path,
            base: image.base,
            size: image.data.len() as u32,
            exports,
            entry: image.entry,
            callbacks: image.tls.as_ref().map_or_else(Vec::new, |t| t.callbacks.clone()),
            needs: Vec::new(),
            refs: 0,
            // the dialog class it registers names its code: it stays
            pinned: own,
            queued: false,
            started: false,
            quiet: false,
            dying: false,
            tls: None,
            cost: (before.0 - self.budget.exports, before.1 - self.budget.names),
        };
        // listed before what it needs is loaded: DLLs may need each other
        let (index, at, base) = (self.modules.len(), self.images.len(), image.base);
        self.modules.push(module);
        self.images.push((base, image));
        for import in &imports {
            let name = if own { undecorated(&import.name) } else { &import.name };
            let address = self.resolve(&import.dll, name, depth + 1, Some(index), &mut *fetch)?;
            let slot = import.slot as usize;
            self.images[at].1.data[slot..slot + 4].copy_from_slice(&address.to_le_bytes());
        }
        self.order.push(base);
        Ok(Some(index))
    }

    /// Takes back what a load that failed had added: the modules past `modules` and `order` of the order.
    pub(super) fn rollback(&mut self, modules: usize, order: usize) {
        for m in self.modules.drain(modules.min(self.modules.len())..) {
            self.budget.exports += m.cost.0;
            self.budget.names += m.cost.1;
        }
        self.order.truncate(order);
        self.images.clear();
        self.forget_needs();
    }

    /// Removes the modules at these bases.
    pub(super) fn remove(&mut self, gone: &[u32]) {
        for m in self.modules.iter().filter(|m| gone.contains(&m.base)) {
            self.budget.exports += m.cost.0;
            self.budget.names += m.cost.1;
        }
        self.modules.retain(|m| !gone.contains(&m.base));
        self.order.retain(|b| !gone.contains(b));
        self.forget_needs();
    }

    fn forget_needs(&mut self) {
        let there: Vec<u32> = self.modules.iter().map(|m| m.base).collect();
        for m in &mut self.modules {
            m.needs.retain(|b| there.contains(b));
        }
    }
}
