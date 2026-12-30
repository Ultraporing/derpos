//! The questions about modules of a 32 bit program while it runs.

use super::dlls::{is_kernel, stem};
use super::*;

/// The handle of KERNEL32, which is no file.
pub(super) const KERNEL: u32 = 0x7FFF_0000;
/// ERROR_INVALID_PARAMETER and ERROR_MOD_NOT_FOUND
const INVALID: u32 = 87;
const NO_MODULE: u32 = 126;

/// Does `name` mean the program: its file name, with or without `.exe`, or its whole path?
pub(super) fn is_program(p: &mut Process, exe: &str, name: &str) -> bool {
    let same = |a: &str, b: &str| a.replace('\\', "/").eq_ignore_ascii_case(&b.replace('\\', "/"));
    if name.contains(['/', '\\']) {
        return same(name, exe) || same(name, &p.installation().windows_name(exe));
    }
    let file = exe.rsplit(['/', '\\']).next().unwrap_or("").to_ascii_lowercase();
    let name = name.to_ascii_lowercase();
    !name.is_empty() && (file == name || file.strip_suffix(".exe") == Some(&name))
}

/// The module of this name, or 0.
pub(super) fn named(p: &mut Process, name: &str) -> u32 {
    let exe = p.exe.clone();
    let program = is_program(p, &exe, name);
    let Some(win32) = p.win32.as_ref() else { return 0 };
    let stem = stem(name);
    if is_kernel(&stem) {
        return KERNEL;
    }
    let loaded = win32.loader.find(&stem).map(|i| win32.loader.modules[i].base);
    loaded.unwrap_or(if program { win32.image } else { 0 })
}

/// The module an address lies in, or 0.
fn holding(p: &Process, address: u32) -> u32 {
    let Some(win32) = p.win32.as_ref() else { return 0 };
    let modules = &win32.loader.modules;
    let dll = modules.iter().find(|m| !m.dying && address.wrapping_sub(m.base) < m.size);
    // the program lies below the DLLs
    let program = (win32.image..dlls::AREA.start as u32).contains(&address);
    dll.map_or(if program { win32.image } else { 0 }, |m| m.base)
}

/// The text at `address`, which is the kernel's address already, 0 for none.
fn text(p: &mut Process, address: u64, wide: bool) -> Option<String> {
    if wide { p.wide(address, 260) } else { p.path(address) }
}

/// `GetModuleHandleEx(flags, name or address, &module)`: the module counts as loaded once more, or stays for good
/// (PIN), unless UNCHANGED_REFCOUNT says to leave it.
fn handle_ex(p: &mut Process, args: &[u64; 8]) -> u64 {
    const PIN: u64 = 1;
    const UNCHANGED: u64 = 2;
    const FROM_ADDRESS: u64 = 4;
    let [flags, what, out, ..] = *args;
    if out == 0 || flags > (PIN | UNCHANGED | FROM_ADDRESS) || flags & (PIN | UNCHANGED) == PIN | UNCHANGED {
        p.set_error(INVALID);
        return 0;
    }
    let module = match what {
        0 => p.win32.as_ref().map_or(0, |w| w.image),
        at if flags & FROM_ADDRESS != 0 => holding(p, at.wrapping_sub(BASE) as u32),
        at => text(p, at, true).map_or(0, |n| named(p, &n)),
    };
    p.store_dword(out, module);
    if module == 0 {
        p.set_error(NO_MODULE);
    }
    if let Some(w) = p.win32.as_mut()
        && let Some(i) = w.loader.index(module)
        && flags & UNCHANGED == 0
    {
        let m = &mut w.loader.modules[i];
        m.pinned |= flags & PIN != 0;
        m.refs = m.refs.saturating_add(1);
    }
    (module != 0) as u64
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
        "GetModuleHandleExW" => handle_ex(p, args),
        // the file of a DLL; the program's own is asked of the 64 bit layer
        "GetModuleFileNameW" => {
            let module = p.win32.as_ref()?.loader.modules.iter().find(|m| m.base as u64 == args[0])?;
            let path = module.path.clone();
            let path = p.installation().windows_name(&path);
            p.cut_name(path, args[1], args[2], true)
        }
        _ => return None,
    })
}
