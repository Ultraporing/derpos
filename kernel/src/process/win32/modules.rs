//! The questions about modules of a 32 bit program while it runs. DLL files are those loaded with the program; more
//! cannot be loaded later.

use super::dlls::{is_kernel, stem};
use super::image::Target;
use super::stubs::Stubs;
use super::*;

/// The handle of KERNEL32, which is no file.
const KERNEL: u32 = 0x7FFF_0000;
/// ERROR_MOD_NOT_FOUND and ERROR_PROC_NOT_FOUND
const NO_MODULE: u32 = 126;
const NO_FUNCTION: u32 = 127;

/// The module of this name, or 0.
fn named(p: &Process, name: &str) -> u32 {
    let Some(win32) = p.win32.as_ref() else { return 0 };
    let stem = stem(name);
    if is_kernel(&stem) {
        return KERNEL;
    }
    let loaded = win32.modules.iter().find(|m| m.stem == stem).map(|m| m.base);
    let program = p.exe.rsplit(['/', '\\']).next().unwrap_or("").eq_ignore_ascii_case(name);
    loaded.unwrap_or(if program { win32.image } else { 0 })
}

/// The module an address lies in, or 0.
fn holding(p: &Process, address: u32) -> u32 {
    let Some(win32) = p.win32.as_ref() else { return 0 };
    let dll = win32.modules.iter().find(|m| address.wrapping_sub(m.base) < m.size);
    // the program lies below the DLLs
    let program = (win32.image..win32.modules.first().map_or(0x3000_0000, |m| m.base)).contains(&address);
    dll.map_or(if program { win32.image } else { 0 }, |m| m.base)
}

/// The text at `address`, which is the kernel's address already, 0 for none.
fn text(p: &mut Process, address: u64, wide: bool) -> Option<String> {
    if wide { p.wide(address, 260) } else { p.path(address) }
}

/// The function `name` (`#n`: by number) of the module at `base`, or 0.
fn procedure(p: &Process, mut base: u32, mut name: String) -> u32 {
    let Some(win32) = p.win32.as_ref() else { return 0 };
    // a chain of forwarders ends somewhere
    for _ in 0..8 {
        if base == KERNEL {
            return Stubs::function("kernel32", &name).unwrap_or(0);
        }
        let Some(module) = win32.modules.iter().find(|m| m.base == base) else { return 0 };
        let Ok(at) = module.exports.binary_search_by(|e| e.name.cmp(&name)) else { return 0 };
        match &module.exports[at].target {
            Target::Rva(rva) => return module.base + rva,
            Target::Forward(to) => {
                let Some((dll, function)) = to.rsplit_once('.') else { return 0 };
                base = named(p, dll);
                name = String::from(function);
            }
        }
    }
    0
}

/// The answer to `name`, or None if it asks nothing about modules. `args` hold the kernel's addresses already.
pub(super) fn call(p: &mut Process, name: &str, args: &[u64; 8]) -> Option<u64> {
    let image = p.win32.as_ref().map_or(0, |w| w.image);
    let wide = name.ends_with('W');
    let found = |p: &mut Process, module: u32| {
        if module == 0 {
            p.set_error(NO_MODULE);
        }
        module as u64
    };
    Some(match name {
        "GetModuleHandleA" | "GetModuleHandleW" => {
            let module = match args[0] {
                0 => image,
                at => text(p, at, wide).map_or(0, |n| named(p, &n)),
            };
            found(p, module)
        }
        // (flags, name or address, &module)
        "GetModuleHandleExW" => {
            const FROM_ADDRESS: u64 = 4;
            let module = match args[1] {
                0 => image,
                at if args[0] & FROM_ADDRESS != 0 => holding(p, at.wrapping_sub(BASE) as u32),
                at => text(p, at, true).map_or(0, |n| named(p, &n)),
            };
            p.store_dword(args[2], module);
            found(p, module).min(1)
        }
        "LoadLibraryA" | "LoadLibraryW" | "LoadLibraryExW" => {
            let module = text(p, args[0], wide).map_or(0, |n| named(p, &n));
            found(p, module)
        }
        // (module, name or number): the name is not translated, a number is no address
        "GetProcAddress" => {
            let function = match args[1] {
                number @ 0..0x1_0000 => Some(alloc::format!("#{number}")),
                at => p.path(BASE + at).filter(|n| !n.starts_with('#')),
            };
            let address = function.map_or(0, |f| procedure(p, args[0] as u32, f));
            if address == 0 {
                p.set_error(NO_FUNCTION);
            }
            address as u64
        }
        // the file of a DLL; the program's own is asked of the 64 bit layer
        "GetModuleFileNameW" => {
            let module = p.win32.as_ref()?.modules.iter().find(|m| m.base as u64 == args[0])?;
            let path = module.path.clone();
            let path = p.installation().windows_name(&path);
            let length = path.encode_utf16().count() as u64;
            p.put_wide(args[1], args[2] & 0xFFFF_FFFF, &path);
            length.min(args[2] & 0xFFFF_FFFF)
        }
        "FreeLibrary" | "DisableThreadLibraryCalls" => 1,
        _ => return None,
    })
}
