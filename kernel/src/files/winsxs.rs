//! A runtime DLL from `\Windows\WinSxS` of the installed Windows (`process/winapi/sidebyside.rs`), read only. The
//! request names an assembly, its key token and `major.minor`; of the folders that fit, the newest is taken, as
//! Windows' publisher policy does.

use super::Files;
use super::installs::system_for;
use super::osdetect::Family;

const ROOT: &str = "/Windows/WinSxS";

/// The build and revision of the folder, if it is one of this assembly: `amd64_<name>_<token>_<version>...`.
fn newer(folder: &str, prefix: &str, version: &str) -> Option<(u32, u32)> {
    let head = folder.get(..prefix.len())?;
    let rest = folder.get(prefix.len()..).filter(|_| head.eq_ignore_ascii_case(prefix))?;
    let mut parts = rest.split('_').next()?.strip_prefix(version)?.split('.');
    let build = parts.next()?.parse().ok()?;
    let revision = parts.next()?.parse().ok()?;
    Some((build, revision))
}

impl Files {
    /// `spec` is `<name>/<token>/<major.minor>/<file>`. The assembly is looked for in the Windows the program runs
    /// under, like its runtime in System32 (`windows_file`).
    pub fn winsxs_file(&mut self, spec: &str) -> crate::process::Response {
        let mut parts = spec.split('/');
        let mut next = || parts.next().filter(|p| !p.is_empty() && !p.starts_with('.')).ok_or("not found");
        let (name, token, version, file) = (next()?, next()?, next()?, next()?);
        if parts.next().is_some() {
            return Err("not found");
        }
        let prefix = alloc::format!("amd64_{name}_{token}_");
        let version = alloc::format!("{version}.");
        let current = self.mounted_volume.as_ref().map(|(id, _)| id.clone()).unwrap_or_default();
        let systems = self.systems_cached();
        let first = || systems.iter().find(|s| s.family == Family::Windows);
        let system = system_for(&systems, &current).or_else(first).and_then(|s| s.drives.first());
        let at = |path: &str| match system {
            Some(id) => super::route::volume_path(id, path),
            None => alloc::string::String::from(path),
        };
        self.for_program(|files| {
            let folders = files.list_dir(&at(ROOT))?;
            let fitting = folders.iter().filter_map(|e| Some((newer(&e.name, &prefix, &version)?, &e.name)));
            let (_, folder) = fitting.max_by_key(|f| f.0).ok_or("not found")?;
            files.read(&at(&alloc::format!("{ROOT}/{folder}/{file}")))
        })
    }
}

pub fn selftest() -> bool {
    let prefix = "amd64_microsoft.vc90.crt_1fc8b3b9a1e18e3b_";
    let folder = "amd64_Microsoft.VC90.CRT_1fc8b3b9a1e18e3b_9.0.30729.9635_none_08e2c157";
    newer(folder, prefix, "9.0.") == Some((30729, 9635))
        && newer(folder, prefix, "8.0.").is_none()
        && newer("amd64_microsoft.vc90.crt_1fc8b3b9a1e18e3b_9.0.x.1_none_1", prefix, "9.0.").is_none()
        && newer("x86_microsoft.vc90.crt_1fc8b3b9a1e18e3b_9.0.1.1_none_1", prefix, "9.0.").is_none()
}
