//! Who would have to provide an imported function, following the rules of the kernel's loader.

use super::apimore::MORE_API;
use super::apinames::API;
use super::modulenames::{RUNTIME_DLLS, SYSTEM_DLLS, USER_NAMES};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// DerpOS or a DLL beside the program has it.
    Present,
    /// kernel32, user32 and the like: DerpOS has to implement it.
    Core,
    /// The C and C++ runtime: a natively loaded runtime DLL would cover it.
    Runtime,
    /// Imported by number: the loader cannot resolve that yet.
    Ordinal,
    /// Another DLL of Windows that could be loaded from the installation.
    System,
    /// A DLL that is neither beside the program nor part of Windows.
    Absent,
}

/// A DLL beside the program that the loader accepts.
pub struct Module {
    pub name: String,
    pub exports: Vec<String>,
}

/// The name of a module without folder and extension, in lower case.
pub fn stem(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name).to_ascii_lowercase();
    String::from(name.strip_suffix(".dll").unwrap_or(&name))
}

/// What DerpOS's own `dsound.dll` (userland/windows/dsound) exports.
const DSOUND: &[&str] = &["DirectSoundCreate", "DirectSoundCreate8", "DirectSoundEnumerateA", "DirectSoundEnumerateW"];

pub fn classify(dll: &str, function: &str, local: &[Module], in_system: &dyn Fn(&str) -> bool) -> Kind {
    let ordinal = function.starts_with('#');
    let implemented = !ordinal && ([API, MORE_API, USER_NAMES].iter().any(|names| names.contains(&function)));
    let mut name = stem(dll);
    let crt = name.starts_with("api-ms-win-crt-");
    if crt {
        name = String::from("ucrtbase");
    }
    let system = SYSTEM_DLLS.contains(&name.as_str()) || name.starts_with("api-ms-");
    let module = local.iter().find(|m| !system && stem(&m.name) == name);
    if ordinal {
        return Kind::Ordinal;
    }
    let directsound = name == "dsound" && module.is_none() && DSOUND.contains(&function);
    if implemented || directsound || module.is_some_and(|m| m.exports.iter().any(|e| e == function)) {
        return Kind::Present;
    }
    if crt || RUNTIME_DLLS.contains(&name.as_str()) {
        Kind::Runtime
    } else if system {
        Kind::Core
    } else if module.is_none() && in_system(&name) {
        Kind::System
    } else {
        Kind::Absent
    }
}
