//! The registry functions that write. Nothing reaches a hive file: all of it goes to the overlay of the run
//! (`regoverlay.rs`). The functions return a Windows error code.

use super::regoverlay::Full;
use super::*;

/// The biggest value a program may write.
const DATA_LIMIT: u64 = 1 << 20;
const NOT_FOUND: u64 = 2;
const ACCESS_DENIED: u64 = 5;
const INVALID_PARAMETER: u64 = 87;
const NO_SYSTEM_RESOURCES: u64 = 1450;

fn code(done: Result<(), Full>) -> u64 {
    done.map_or(NO_SYSTEM_RESOURCES, |()| 0)
}

impl Process {
    /// `RegCreateKey(Ex)`: the key is opened, and made if it is not there.
    fn create_key(&mut self, handle: u64, sub: u64, ansi: bool, result: u64, disposition: u64) -> u64 {
        let path = match self.registry_text(sub, ansi).and_then(|sub| self.key_path(handle, &sub)) {
            Ok(path) => path,
            Err(error) => return error as u64,
        };
        let there = self.key_exists(&path);
        if !there {
            let done = code(self.shared.registry.lock().create(&path));
            if done != 0 {
                return done;
            }
        }
        // REG_CREATED_NEW_KEY or REG_OPENED_EXISTING_KEY
        self.store_dword(disposition, 1 + there as u32);
        self.open_key(path, result)
    }

    /// Writes a value of the key `sub` below `handle`. ANSI strings are kept as UTF-16, as the hives hold them.
    fn set_value(&mut self, path: &str, name: &str, kind: u32, data: u64, size: u64, ansi: bool) -> u64 {
        let size = size & 0xFFFF_FFFF;
        if size > DATA_LIMIT || (size != 0 && !self.accessible(data, size, false)) {
            return INVALID_PARAMETER;
        }
        let Some(mut bytes) = (0..size).map(|i| self.read_byte(data + i).ok()).collect::<Option<Vec<u8>>>() else {
            return INVALID_PARAMETER;
        };
        if ansi && matches!(kind, 1 | 2 | 7) {
            bytes = String::from_utf8_lossy(&bytes).encode_utf16().flat_map(u16::to_le_bytes).collect();
        }
        code(self.shared.registry.lock().set(path, name, kind, bytes))
    }

    fn delete_value(&mut self, handle: u64, name: u64, ansi: bool) -> u64 {
        let found = self.registry_text(name, ansi).and_then(|n| Ok((self.key_path(handle, "")?, n)));
        let (path, name) = match found {
            Ok(found) => found,
            Err(error) => return error as u64,
        };
        let wanted = name.to_lowercase();
        if !self.key_values(&path).iter().any(|v| v.0.to_lowercase() == wanted) {
            return NOT_FOUND;
        }
        code(self.shared.registry.lock().delete_value(&path, &name))
    }

    /// `RegDeleteKey` (a key without subkeys) and `RegDeleteTree` (all below; the key itself only if it is named).
    fn delete_key(&mut self, handle: u64, sub: u64, ansi: bool, tree: bool) -> u64 {
        let found = self.registry_text(sub, ansi).and_then(|sub| Ok((self.key_path(handle, &sub)?, sub)));
        let (path, sub) = match found {
            Ok(found) => found,
            Err(error) => return error as u64,
        };
        // a root and the hives below HKLM stay
        let depth = path.matches('\\').count();
        if depth == 0 || (depth == 1 && path.starts_with("HKLM")) {
            return ACCESS_DENIED;
        }
        if !self.key_exists(&path) {
            return NOT_FOUND;
        }
        let subkeys = self.key_subkeys(&path);
        if tree && sub.is_empty() {
            for value in self.key_values(&path) {
                let done = code(self.shared.registry.lock().delete_value(&path, &value.0));
                if done != 0 {
                    return done;
                }
            }
            for name in subkeys {
                let done = code(self.shared.registry.lock().delete_key(&alloc::format!("{path}\\{name}")));
                if done != 0 {
                    return done;
                }
            }
            return 0;
        }
        if !tree && !subkeys.is_empty() {
            return ACCESS_DENIED;
        }
        code(self.shared.registry.lock().delete_key(&path))
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let ansi = name.ends_with('A');
    match name {
        // RegCreateKey(key, subkey, &result)
        "RegCreateKeyA" | "RegCreateKeyW" => Done::Return(p.create_key(a[0], a[1], ansi, a[2], 0)),
        // RegCreateKeyEx(key, subkey, reserved, class, options, access, security, &result, &disposition)
        "RegCreateKeyExA" | "RegCreateKeyExW" => {
            let (result, disposition) = (p.stack_argument(rsp, 3), p.stack_argument(rsp, 4));
            Done::Return(p.create_key(a[0], a[1], ansi, result, disposition))
        }
        // RegSetValueEx(key, name, reserved, type, data, size)
        "RegSetValueExA" | "RegSetValueExW" => {
            let (data, size) = (p.stack_argument(rsp, 0), p.stack_argument(rsp, 1));
            let found = p.registry_text(a[1], ansi).and_then(|n| Ok((p.key_path(a[0], "")?, n)));
            Done::Return(match found {
                Ok((path, value)) => p.set_value(&path, &value, a[3] as u32, data, size, ansi),
                Err(error) => error as u64,
            })
        }
        // RegSetKeyValueW(key, subkey, name, type, data, size)
        "RegSetKeyValueW" => {
            let (data, size) = (p.stack_argument(rsp, 0), p.stack_argument(rsp, 1));
            let texts = p.registry_text(a[1], false).and_then(|sub| Ok((sub, p.registry_text(a[2], false)?)));
            let found = texts.and_then(|(sub, value)| Ok((p.key_path(a[0], &sub)?, value)));
            Done::Return(match found {
                Ok((path, value)) => p.set_value(&path, &value, a[3] as u32, data, size, false),
                Err(error) => error as u64,
            })
        }
        "RegDeleteValueA" | "RegDeleteValueW" => Done::Return(p.delete_value(a[0], a[1], ansi)),
        "RegDeleteKeyA" | "RegDeleteKeyW" | "RegDeleteKeyExA" | "RegDeleteKeyExW" => {
            Done::Return(p.delete_key(a[0], a[1], ansi, false))
        }
        "RegDeleteTreeW" => Done::Return(p.delete_key(a[0], a[1], false, true)),
        "RegFlushKey" => Done::Return(0),
        _ => Done::Next,
    }
}
