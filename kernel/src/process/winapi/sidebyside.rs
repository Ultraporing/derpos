//! Side-by-side assemblies: a program's manifest names the versions of the Visual C++ runtimes it was built with, and
//! those lie in `\Windows\WinSxS` of the installed Windows, or in a folder of that name beside the program. Only
//! the runtime DLLs are taken (`RUNTIME_DLLS`). The manifest and the image are untrusted.

use super::*;
use pecheck::number;

/// The biggest manifest that is read, and the most assemblies taken from it.
const MANIFEST: usize = 64 << 10;
const ASSEMBLIES: usize = 8;
const RT_MANIFEST: u64 = 24;

/// An assembly the manifest depends on: `microsoft.vc90.crt`, its key token and `9.0`.
#[derive(Clone)]
pub(super) struct Assembly {
    name: String,
    token: String,
    version: String,
}

impl Assembly {
    /// Does this assembly hold the runtime DLL `stem`? `microsoft.vc90.crt` holds `msvcr90` and `msvcp90`.
    fn holds(&self, stem: &str) -> bool {
        let digits = self.name.strip_prefix("microsoft.vc").and_then(|n| n.split_once('.')).map(|n| n.0);
        digits.is_some_and(|d| ["msvcr", "msvcp", "msvcm"].iter().any(|prefix| stem.strip_prefix(prefix) == Some(d)))
    }

    /// Where the file server finds `file` of this assembly in the installed Windows.
    pub(super) fn system_path(&self, file: &str) -> String {
        alloc::format!("/@winsxs/{}/{}/{}/{file}", self.name, self.token, self.version)
    }
}

/// A word of an assembly's identity: only what a folder name of WinSxS may hold.
fn word(text: &str) -> Option<String> {
    let fine = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    let plain = !text.is_empty() && text.len() <= 64 && text.chars().all(fine) && !text.starts_with('.');
    plain.then(|| text.to_ascii_lowercase())
}

/// The value of the attribute `name` in the tag text.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag;
    while let Some(at) = rest.find(name) {
        let before = rest[..at].chars().next_back();
        let after = rest[at + name.len()..].trim_start();
        rest = &rest[at + name.len()..];
        if before.is_some_and(|c| !c.is_whitespace()) {
            continue;
        }
        let Some(value) = after.strip_prefix('=').map(str::trim_start) else { continue };
        let quote = value.chars().next().filter(|&c| c == '"' || c == '\'')?;
        return value[1..].split_once(quote).map(|v| v.0);
    }
    None
}

/// The assemblies the manifest depends on.
fn dependencies(manifest: &str) -> Vec<Assembly> {
    let mut found = Vec::new();
    for part in manifest.split("dependentAssembly").skip(1) {
        let Some(tag) = part.split_once("assemblyIdentity").and_then(|p| p.1.split_once('>')).map(|p| p.0) else {
            continue;
        };
        let version = attribute(tag, "version").and_then(|v| {
            let mut parts = v.split('.');
            let major: u16 = parts.next()?.parse().ok()?;
            let minor: u16 = parts.next()?.parse().ok()?;
            Some(alloc::format!("{major}.{minor}"))
        });
        let amd64 = attribute(tag, "processorArchitecture").is_none_or(|a| a == "*" || a.eq_ignore_ascii_case("amd64"));
        let name = attribute(tag, "name").and_then(word);
        let token = attribute(tag, "publicKeyToken").and_then(word);
        if let (Some(name), Some(token), Some(version), true) = (name, token, version, amd64)
            && found.len() < ASSEMBLIES
        {
            found.push(Assembly { name, token, version });
        }
    }
    found
}

/// The first manifest in the resources of the image.
fn embedded(file: &[u8]) -> Option<&[u8]> {
    let header = pecheck::parse(file).ok()?;
    let pe = number(file, 0x3C, 4)?;
    let resources = number(file, pe + 24 + 112 + 16, 4)?;
    let offset = |rva: u64| {
        let section = header.sections.iter().find(|s| rva >= s.rva && rva - s.rva < s.copy)?;
        Some(section.raw + (rva - section.rva))
    };
    if resources == 0 {
        return None;
    }
    let tree = offset(resources)?;
    // type, then the first name, then the first language: each a table of (id, where) after 16 bytes
    let mut table = tree;
    let mut wanted = Some(RT_MANIFEST);
    for _ in 0..3 {
        let count = number(file, table + 12, 2)? + number(file, table + 14, 2)?;
        let entry = (0..count.min(256))
            .map(|i| table + 16 + i * 8)
            .find(|&at| wanted.is_none_or(|id| number(file, at, 4) == Some(id)))?;
        let to = number(file, entry + 4, 4)?;
        table = tree + (to & 0x7FFF_FFFF);
        wanted = None;
    }
    let (rva, size) = (number(file, table, 4)?, number(file, table + 4, 4)?);
    pecheck::bytes(file, offset(rva)?, size.min(MANIFEST as u64))
}

impl Process {
    /// Reads the program's manifest, from its resources or else the file `<program>.manifest`.
    pub(super) fn read_manifest(&mut self, image: &[u8], fetch: &mut Fetch<'_>) {
        let text = match embedded(image) {
            Some(data) => Some(data.to_vec()),
            None => {
                let beside = alloc::format!("{}.manifest", self.winx.program);
                let path = self.dos_path(&beside, false);
                fetch.as_mut().and_then(|fetch| fetch(&path)).filter(|data| data.len() <= MANIFEST)
            }
        };
        let text = text.unwrap_or_default();
        self.winx.assemblies = dependencies(&String::from_utf8_lossy(&text));
    }

    /// Where the manifest says `file` (the DLL `stem`) comes from: WinSxS first, then the folder beside the program.
    pub(super) fn assembly_candidates(&self, stem: &str, file: &str) -> Vec<String> {
        let wanted = self.winx.assemblies.iter().filter(|a| a.holds(stem));
        wanted.flat_map(|a| [a.system_path(file), alloc::format!("{}{}\\{file}", self.winx.folder, a.name)]).collect()
    }
}

pub(super) fn selftest() -> bool {
    let manifest = "<assembly><dependency><dependentAssembly><assemblyIdentity type=\"win32\" \
        name=\"Microsoft.VC90.CRT\" version=\"9.0.21022.8\" processorArchitecture=\"amd64\" \
        publicKeyToken=\"1fc8b3b9a1e18e3b\"></assemblyIdentity></dependentAssembly></dependency>\
        <dependency><dependentAssembly><assemblyIdentity name='..\\x' version='1.0' publicKeyToken='a'/>\
        </dependentAssembly></dependency></assembly>";
    let found = dependencies(manifest);
    found.len() == 1
        && found[0].holds("msvcr90")
        && found[0].holds("msvcp90")
        && !found[0].holds("msvcr80")
        && !found[0].holds("kernel32")
        && found[0].system_path("msvcr90.dll") == "/@winsxs/microsoft.vc90.crt/1fc8b3b9a1e18e3b/9.0/msvcr90.dll"
}
