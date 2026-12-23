//! The registry functions that read. A key is named by its whole path (`HKLM\Software\...`); what it holds is the
//! hive of the installed Windows with what the run wrote over it (`regoverlay.rs`, `regwrite.rs`).

use super::regoverlay::BaseValues;
use super::*;

/// Keys a program may have open at the same time.
const OPEN_KEYS: usize = 4096;
const PATH_LENGTH: usize = 1024;

impl Process {
    /// The index of the hive in the first of these files that exists and is a registry hive.
    fn hive_index(&mut self, candidates: &[String]) -> Option<usize> {
        for path in candidates {
            if let Some(i) = self.winx.hives.iter().position(|(p, _)| p == path) {
                return Some(i);
            }
        }
        for path in candidates {
            if self.winx.hives_missing.contains(path) {
                continue;
            }
            match self.ask(Request::Load(path.clone())) {
                Ok(data) if crate::registry::Hive::new(&data).is_some() => {
                    self.winx.hives.push((path.clone(), data));
                    return Some(self.winx.hives.len() - 1);
                }
                _ if self.winx.hives_missing.len() < 256 => self.winx.hives_missing.push(path.clone()),
                _ => {}
            }
        }
        None
    }

    /// The hive and key cell of a key path. HKEY_LOCAL_MACHINE\SOFTWARE is Windows/System32/config/SOFTWARE of an
    /// installed Windows or, if there is no Windows, NTUSER.DAT, SOFTWARE.HIV and the like in the root folder.
    fn base_key(&mut self, path: &str) -> Option<(usize, u32)> {
        let (root, sub) = path.split_once('\\').unwrap_or((path, ""));
        let (hive, sub) = match root {
            "HKCU" => (self.hive_index(&["/NTUSER.DAT".into(), "/NTUSER.HIV".into()])?, sub),
            "HKLM" => {
                let (name, rest) = sub.split_once('\\').unwrap_or((sub, ""));
                if name.is_empty() || name.starts_with('.') || name.contains([':', '/']) {
                    return None;
                }
                let files = [alloc::format!("/Windows/System32/config/{name}"), alloc::format!("/{name}.HIV")];
                (self.hive_index(&files)?, rest)
            }
            _ => return None,
        };
        let view = crate::registry::Hive::new(&self.winx.hives[hive].1)?;
        Some((hive, view.find_from(view.root()?, sub)?))
    }

    /// The path of the key that `sub` names below the key behind `handle`; Err is a Windows error code.
    pub(super) fn key_path(&mut self, handle: u64, sub: &str) -> Result<String, u32> {
        let open = handle.checked_sub(REG_BASE).filter(|&n| n < OPEN_KEYS as u64);
        let mut path = match open {
            Some(n) => self.winx.keys.get(n as usize).cloned().flatten().ok_or(6u32)?,
            None => String::from(match handle as u32 {
                0x8000_0000 => "HKLM\\SOFTWARE\\Classes",
                0x8000_0001 => "HKCU",
                0x8000_0002 => "HKLM",
                _ => return Err(6),
            }),
        };
        for part in sub.split('\\').filter(|p| !p.is_empty()) {
            path.push('\\');
            path.push_str(part);
        }
        if path.len() > PATH_LENGTH || path.matches('\\').count() > 64 { Err(87) } else { Ok(path) }
    }

    pub(super) fn key_exists(&mut self, path: &str) -> bool {
        let in_base = !path.contains('\\') || self.base_key(path).is_some();
        self.shared.registry.lock().exists(path, in_base)
    }

    /// A new handle of the key, written to `result`.
    pub(super) fn open_key(&mut self, path: String, result: u64) -> u64 {
        let slot = self.winx.keys.iter().position(Option::is_none).unwrap_or(self.winx.keys.len());
        if slot >= OPEN_KEYS || !self.accessible(result, 8, true) {
            return 8;
        }
        if slot == self.winx.keys.len() {
            self.winx.keys.push(None);
        }
        self.winx.keys[slot] = Some(path);
        self.store_qword(result, REG_BASE + slot as u64);
        0
    }

    pub(super) fn close_key(&mut self, handle: u64) {
        if let Some(slot) = handle.checked_sub(REG_BASE).and_then(|n| self.winx.keys.get_mut(n as usize)) {
            *slot = None;
        }
    }

    /// The values of a key, as name, type and data.
    pub(super) fn key_values(&mut self, path: &str) -> BaseValues {
        let found = self.base_key(path);
        let base = found
            .and_then(|(hive, key)| Some(crate::registry::Hive::new(&self.winx.hives[hive].1)?.values(key)))
            .unwrap_or_default();
        let base = base.into_iter().map(|v| (v.name, v.kind, v.data)).collect();
        self.shared.registry.lock().values(path, base)
    }

    pub(super) fn key_subkeys(&mut self, path: &str) -> Vec<String> {
        let found = self.base_key(path);
        let base = found
            .and_then(|(hive, key)| Some(crate::registry::Hive::new(&self.winx.hives[hive].1)?.subkeys(key)))
            .unwrap_or_default();
        let base = base.into_iter().map(|(name, _)| name).collect();
        self.shared.registry.lock().subkeys(path, base)
    }

    /// Gives a value's data to the program the way RegQueryValueEx does; returns the Windows error code.
    fn registry_answer(
        &mut self,
        kind: u32,
        mut data: Vec<u8>,
        ansi: bool,
        type_at: u64,
        data_at: u64,
        size_at: u64,
    ) -> u64 {
        if ansi && matches!(kind, 1 | 2 | 7) {
            let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            data = String::from_utf16_lossy(&units).into_bytes();
            if data.last() != Some(&0) {
                data.push(0);
            }
        }
        self.store_dword(type_at, kind);
        if size_at == 0 {
            return if data_at == 0 { 0 } else { 87 };
        }
        if !self.accessible(size_at, 4, true) {
            return 87;
        }
        let capacity = self.peek32(size_at) as usize;
        let length = data.len();
        self.store_dword(size_at, length as u32);
        if data_at == 0 {
            return 0;
        }
        if capacity < length {
            return 234; // ERROR_MORE_DATA
        }
        if self.copy_out(data_at, &data).is_err() {
            return 87;
        }
        0
    }

    /// The value of this name in the key, given to the program; 2 if there is none.
    fn answer_value(&mut self, path: &str, name: &str, ansi: bool, type_at: u64, data_at: u64, size_at: u64) -> u64 {
        let wanted = name.to_lowercase();
        match self.key_values(path).into_iter().find(|v| v.0.to_lowercase() == wanted) {
            Some((_, kind, data)) => self.registry_answer(kind, data, ansi, type_at, data_at, size_at),
            None => {
                self.store_dword(type_at, 0);
                2
            }
        }
    }

    /// A string argument of a registry call: 0 is the empty string.
    pub(super) fn registry_text(&mut self, address: u64, ansi: bool) -> Result<String, u32> {
        match address {
            0 => Ok(String::new()),
            _ if ansi => self.path_text(address).ok_or(87),
            _ => self.wide(address, 512).ok_or(87),
        }
    }

    /// Writes a name into `buffer` of `*length` characters, as the enumerating functions do.
    fn enum_name(&mut self, buffer: u64, length: u64, name: &str) -> u64 {
        if !self.accessible(length, 4, true) {
            return 87;
        }
        let capacity = self.peek32(length) as u64;
        let n = self.put_wide(buffer, capacity, name);
        self.store_dword(length, n as u32);
        if n >= capacity { 234 } else { 0 }
    }

    fn query_info(&mut self, rsp: u64, handle: u64) -> u64 {
        let Ok(path) = self.key_path(handle, "") else { return 6 };
        let subkeys = self.key_subkeys(&path);
        let values = self.key_values(&path);
        let units = |s: &str| s.encode_utf16().count() as u32;
        let results = [
            subkeys.len() as u32,
            subkeys.iter().map(|n| units(n)).max().unwrap_or(0),
            0,
            values.len() as u32,
            values.iter().map(|v| units(&v.0)).max().unwrap_or(0),
            values.iter().map(|v| v.2.len() as u32).max().unwrap_or(0),
        ];
        for (i, value) in results.into_iter().enumerate() {
            let at = self.stack_argument(rsp, i as u64);
            self.store_dword(at, value);
        }
        0
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let ansi = name.ends_with('A');
    match name {
        // RegOpenKeyEx(key, subkey, options, access, &result)
        "RegOpenKeyExW" | "RegOpenKeyExA" => {
            let result = p.stack_argument(rsp, 0);
            let path = p.registry_text(a[1], ansi).and_then(|sub| p.key_path(a[0], &sub));
            Done::Return(match path {
                Ok(path) if p.key_exists(&path) => p.open_key(path, result),
                Ok(_) => 2,
                Err(error) => error as u64,
            })
        }
        "RegCloseKey" => {
            p.close_key(a[0]);
            Done::Return(0)
        }
        // RegQueryValueEx(key, name, reserved, &type, data, &size)
        "RegQueryValueExW" | "RegQueryValueExA" => {
            let (data_at, size_at) = (p.stack_argument(rsp, 0), p.stack_argument(rsp, 1));
            let found = p.registry_text(a[1], ansi).and_then(|n| Ok((p.key_path(a[0], "")?, n)));
            Done::Return(match found {
                Ok((path, value)) => p.answer_value(&path, &value, ansi, a[3], data_at, size_at),
                Err(error) => error as u64,
            })
        }
        // RegGetValueW(key, subkey, value, flags, &type, data, &size)
        "RegGetValueW" => {
            let (type_at, data_at, size_at) =
                (p.stack_argument(rsp, 0), p.stack_argument(rsp, 1), p.stack_argument(rsp, 2));
            let texts = p.registry_text(a[1], false).and_then(|sub| Ok((sub, p.registry_text(a[2], false)?)));
            let found = texts.and_then(|(sub, value)| Ok((p.key_path(a[0], &sub)?, value)));
            Done::Return(match found {
                Ok((path, value)) if p.key_exists(&path) => {
                    p.answer_value(&path, &value, false, type_at, data_at, size_at)
                }
                Ok(_) => 2,
                Err(error) => error as u64,
            })
        }
        // RegEnumKeyExW(key, index, &name, &name length, reserved, class, class length, time)
        "RegEnumKeyExW" => {
            let Ok(path) = p.key_path(a[0], "") else { return Done::Return(6) };
            let subkey = p.key_subkeys(&path).into_iter().nth(a[1] as u32 as usize);
            Done::Return(subkey.map_or(259, |entry| p.enum_name(a[2], a[3], &entry)))
        }
        // RegEnumValueW(key, index, &name, &name length, reserved, &type, data, &data length)
        "RegEnumValueW" => {
            let (type_at, data_at, size_at) =
                (p.stack_argument(rsp, 1), p.stack_argument(rsp, 2), p.stack_argument(rsp, 3));
            let Ok(path) = p.key_path(a[0], "") else { return Done::Return(6) };
            let Some((value, kind, data)) = p.key_values(&path).into_iter().nth(a[1] as u32 as usize) else {
                return Done::Return(259);
            };
            Done::Return(match p.enum_name(a[2], a[3], &value) {
                0 => p.registry_answer(kind, data, false, type_at, data_at, size_at),
                error => error,
            })
        }
        "RegQueryInfoKeyA" | "RegQueryInfoKeyW" => Done::Return(p.query_info(rsp, a[0])),
        _ => Done::Next,
    }
}
