//! The registry functions.

use super::*;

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
                _ => self.winx.hives_missing.push(path.clone()),
            }
        }
        None
    }

    /// The hive and key cell for a key handle and a path below it. The predefined handles use the files of an
    /// installed Windows (HKEY_LOCAL_MACHINE\SOFTWARE is Windows/System32/config/SOFTWARE) or, if there is no
    /// Windows, NTUSER.DAT, SOFTWARE.HIV and the like in the root folder.
    fn registry_key(&mut self, handle: u64, sub: &str) -> Option<(usize, u32)> {
        let sub = sub.trim_matches(['\\', '/']);
        let open = handle.checked_sub(REG_BASE).filter(|&n| n < 4096);
        let (hive, start, rest): (usize, Option<u32>, String) = if let Some(n) = open {
            let (hive, key) = *self.winx.keys.get(n as usize)?;
            (hive, Some(key), String::from(sub))
        } else {
            match handle as u32 {
                0x8000_0001 => (
                    self.hive_index(&[String::from("/NTUSER.DAT"), String::from("/NTUSER.HIV")])?,
                    None,
                    String::from(sub),
                ),
                0x8000_0002 => {
                    let (name, rest) = sub.split_once(['\\', '/']).unwrap_or((sub, ""));
                    if name.is_empty() {
                        return None;
                    }
                    (
                        self.hive_index(&[
                            alloc::format!("/Windows/System32/config/{name}"),
                            alloc::format!("/{name}.HIV"),
                        ])?,
                        None,
                        String::from(rest),
                    )
                }
                0x8000_0000 => (
                    self.hive_index(&[
                        String::from("/Windows/System32/config/SOFTWARE"),
                        String::from("/SOFTWARE.HIV"),
                    ])?,
                    None,
                    alloc::format!("Classes\\{sub}"),
                ),
                _ => return None,
            }
        };
        let hive_data = &self.winx.hives[hive].1;
        let hive_view = crate::registry::Hive::new(hive_data)?;
        let key = hive_view.find_from(start.map_or_else(|| hive_view.root(), Some)?, &rest)?;
        Some((hive, key))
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
        let capacity = unsafe { (size_at as *const u32).read_unaligned() } as usize;
        let length = data.len();
        unsafe { (size_at as *mut u32).write_unaligned(length as u32) };
        if data_at == 0 {
            return 0;
        }
        if capacity < length {
            return 234; // ERROR_MORE_DATA
        }
        if !self.accessible(data_at, length as u64, true) {
            return 87;
        }
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), data_at as *mut u8, length) };
        0
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    match name {
        // RegOpenKeyEx(key, subkey, options, access, &result)
        "RegOpenKeyExW" | "RegOpenKeyExA" => {
            let sub = if a[1] == 0 {
                Some(String::new())
            } else if name == "RegOpenKeyExA" {
                p.path(a[1])
            } else {
                p.wide(a[1], 512)
            };
            let result = p.stack_argument(rsp, 0);
            let Some(sub) = sub else { return Done::Return(87) };
            match p.registry_key(a[0], &sub) {
                Some(entry) if p.winx.keys.len() < 4096 => {
                    p.winx.keys.push(entry);
                    p.store_qword(result, REG_BASE + p.winx.keys.len() as u64 - 1);
                    Done::Return(0)
                }
                _ => Done::Return(2),
            }
        }
        "RegCloseKey" => Done::Return(0),
        // RegQueryValueEx(key, name, reserved, &type, data, &size)
        "RegQueryValueExW" | "RegQueryValueExA" => {
            let value_name = if a[1] == 0 {
                Some(String::new())
            } else if name == "RegQueryValueExA" {
                p.path(a[1])
            } else {
                p.wide(a[1], 512)
            };
            let (data_at, size_at) = (p.stack_argument(rsp, 0), p.stack_argument(rsp, 1));
            let Some(value_name) = value_name else { return Done::Return(87) };
            let Some(&(hive, key)) = a[0].checked_sub(REG_BASE).and_then(|n| p.winx.keys.get(n as usize)) else {
                return Done::Return(6);
            };
            let found = crate::registry::Hive::new(&p.winx.hives[hive].1)
                .and_then(|h| h.values(key).into_iter().find(|v| v.name.eq_ignore_ascii_case(&value_name)));
            match found {
                Some(v) => {
                    Done::Return(p.registry_answer(v.kind, v.data, name == "RegQueryValueExA", a[3], data_at, size_at))
                }
                None => {
                    p.store_dword(a[3], 0);
                    Done::Return(2)
                }
            }
        }
        // RegGetValueW(key, subkey, value, flags, &type, data, &size)
        "RegGetValueW" => {
            let sub = if a[1] == 0 { Some(String::new()) } else { p.wide(a[1], 512) };
            let value_name = if a[2] == 0 { Some(String::new()) } else { p.wide(a[2], 512) };
            let (type_at, data_at, size_at) =
                (p.stack_argument(rsp, 0), p.stack_argument(rsp, 1), p.stack_argument(rsp, 2));
            let (Some(sub), Some(value_name)) = (sub, value_name) else { return Done::Return(87) };
            let Some((hive, key)) = p.registry_key(a[0], &sub) else { return Done::Return(2) };
            let found = crate::registry::Hive::new(&p.winx.hives[hive].1)
                .and_then(|h| h.values(key).into_iter().find(|v| v.name.eq_ignore_ascii_case(&value_name)));
            match found {
                Some(v) => Done::Return(p.registry_answer(v.kind, v.data, false, type_at, data_at, size_at)),
                None => Done::Return(2),
            }
        }
        // RegEnumKeyExW(key, index, &name, &name length, reserved, class, class length, time)
        "RegEnumKeyExW" => {
            let Some(&(hive, key)) = a[0].checked_sub(REG_BASE).and_then(|n| p.winx.keys.get(n as usize)) else {
                return Done::Return(6);
            };
            let subkey = crate::registry::Hive::new(&p.winx.hives[hive].1)
                .and_then(|h| h.subkeys(key).into_iter().nth(a[1] as usize));
            let Some((entry, _)) = subkey else { return Done::Return(259) };
            if !p.accessible(a[3], 4, true) {
                return Done::Return(87);
            }
            let capacity = unsafe { (a[3] as *const u32).read_unaligned() } as u64;
            let n = p.put_wide(a[2], capacity, &entry);
            if n >= capacity {
                unsafe { (a[3] as *mut u32).write_unaligned(n as u32) };
                return Done::Return(234);
            }
            unsafe { (a[3] as *mut u32).write_unaligned(n as u32) };
            Done::Return(0)
        }
        // RegEnumValueW(key, index, &name, &name length, reserved, &type, data, &data length)
        "RegEnumValueW" => {
            let (type_at, data_at, size_at) =
                (p.stack_argument(rsp, 1), p.stack_argument(rsp, 2), p.stack_argument(rsp, 3));
            let Some(&(hive, key)) = a[0].checked_sub(REG_BASE).and_then(|n| p.winx.keys.get(n as usize)) else {
                return Done::Return(6);
            };
            let value = crate::registry::Hive::new(&p.winx.hives[hive].1)
                .and_then(|h| h.values(key).into_iter().nth(a[1] as usize));
            let Some(v) = value else { return Done::Return(259) };
            if !p.accessible(a[3], 4, true) {
                return Done::Return(87);
            }
            let capacity = unsafe { (a[3] as *const u32).read_unaligned() } as u64;
            let n = p.put_wide(a[2], capacity, &v.name);
            unsafe { (a[3] as *mut u32).write_unaligned(n as u32) };
            if n >= capacity {
                return Done::Return(234);
            }
            Done::Return(p.registry_answer(v.kind, v.data, false, type_at, data_at, size_at))
        }
        _ => Done::Next,
    }
}
