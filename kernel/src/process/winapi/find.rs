//! `FindFirstFile`, `FindNextFile` and `FindClose`: the folder is listed once, the matches are handed out one by one.

use super::*;

/// Find handles are this plus the slot.
const FIND_BASE: u64 = 0x5800_0000;
/// Searches a program may have open at the same time.
const FIND_LIMIT: usize = 64;

/// An open search: the entries that matched as (name, kind, size) and the next one to hand out.
pub(super) struct Find {
    entries: Vec<(String, u8, u64)>,
    at: usize,
}

/// `dwFileAttributes`: a folder, or a file ready to be archived.
pub(super) fn attributes_of(kind: u8) -> u32 {
    if kind == b'd' { 0x10 } else { 0x20 }
}

/// Attributes and size as `WIN32_FIND_DATA` and `WIN32_FILE_ATTRIBUTE_DATA` begin: the times between are left 0.
pub(super) fn put_attributes(data: &mut [u8], attributes: u32, size: u64) {
    data[0..4].copy_from_slice(&attributes.to_le_bytes());
    data[28..32].copy_from_slice(&((size >> 32) as u32).to_le_bytes());
    data[32..36].copy_from_slice(&(size as u32).to_le_bytes());
}

/// The size of a `WIN32_FIND_DATAW` or `WIN32_FIND_DATAA`.
fn find_data_length(wide: bool) -> usize {
    if wide { 592 } else { 320 }
}

impl Process {
    /// Writes a `WIN32_FIND_DATAW` or `WIN32_FIND_DATAA`. The times are not known (0).
    fn find_data(&mut self, address: u64, entry: &(String, u8, u64), wide: bool) -> bool {
        let length = find_data_length(wide);
        if !self.accessible(address, length as u64, true) {
            return false;
        }
        let mut data = [0u8; 592];
        let size = if entry.1 == b'd' { 0 } else { entry.2 };
        put_attributes(&mut data, attributes_of(entry.1), size);
        if wide {
            for (i, unit) in entry.0.encode_utf16().take(259).enumerate() {
                data[44 + i * 2..46 + i * 2].copy_from_slice(&unit.to_le_bytes());
            }
        } else {
            // cut at a character, not inside one
            let end = (0..=entry.0.len().min(259)).rev().find(|&i| entry.0.is_char_boundary(i)).unwrap_or(0);
            let name = &entry.0.as_bytes()[..end];
            data[44..44 + name.len()].copy_from_slice(name);
        }
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), address as *mut u8, length) }
        true
    }

    /// Starts a search for `path` (the last part may have wildcards); returns the handle.
    fn find_first(&mut self, path: &str, data: u64, wide: bool) -> u64 {
        let path = self.user_path(path, true);
        let (folder, pattern) = match path.rsplit_once('/') {
            Some(("", pattern)) => ("/", pattern),
            Some(split) => split,
            None => (".", path.as_str()),
        };
        let Ok(mut entries) = self.list(folder) else {
            self.win_error = 3;
            return INVALID_HANDLE as u64;
        };
        entries.retain(|e| e.0 != "." && e.0 != ".." && wildcard::matches(pattern, &e.0));
        // like Windows: below the root, a search for everything also finds the folder itself and the one above
        let root =
            folder == "." || crate::files::route::split_volume(folder).map_or(folder == "/", |(_, rest)| rest == "/");
        if !root {
            let dots = [".", ".."].into_iter().filter(|d| wildcard::matches(pattern, d));
            entries.splice(0..0, dots.map(|d| (String::from(d), b'd', 0)));
        }
        let Some(first) = entries.first() else {
            self.win_error = 2;
            return INVALID_HANDLE as u64;
        };
        let free = self.winx.finds.iter().position(Option::is_none).unwrap_or(self.winx.finds.len());
        if free >= FIND_LIMIT {
            self.win_error = 8;
            return INVALID_HANDLE as u64;
        }
        if !self.find_data(data, first, wide) {
            self.win_error = 87;
            return INVALID_HANDLE as u64;
        }
        let find = Some(Find { entries, at: 1 });
        match self.winx.finds.get_mut(free) {
            Some(slot) => *slot = find,
            None => self.winx.finds.push(find),
        }
        FIND_BASE + free as u64
    }

    fn find_slot(&mut self, handle: u64) -> Option<&mut Option<Find>> {
        let slot = usize::try_from(handle.checked_sub(FIND_BASE)?).ok()?;
        self.winx.finds.get_mut(slot).filter(|f| f.is_some())
    }

    fn find_next(&mut self, handle: u64, data: u64, wide: bool) -> bool {
        let Some(Some(find)) = self.find_slot(handle) else {
            self.win_error = 6;
            return false;
        };
        let Some(entry) = find.entries.get(find.at).cloned() else {
            self.win_error = 18;
            return false;
        };
        // checked before the entry is used up
        if !self.accessible(data, find_data_length(wide) as u64, true) {
            self.win_error = 87;
            return false;
        }
        if let Some(Some(find)) = self.find_slot(handle) {
            find.at += 1;
        }
        self.find_data(data, &entry, wide)
    }
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let wide = name.ends_with('W');
    match name {
        "FindFirstFileA" | "FindFirstFileW" | "FindFirstFileExW" => {
            // the Ex form has the data as its third argument, after the information level
            let data = if name == "FindFirstFileExW" { a[2] } else { a[1] };
            match p.text_of(a[0], -1, wide) {
                Some(path) => Done::Return(p.find_first(&path, data, wide)),
                None => {
                    p.win_error = 87;
                    Done::Return(INVALID_HANDLE as u64)
                }
            }
        }
        "FindNextFileA" | "FindNextFileW" => Done::Return(p.find_next(a[0], a[1], wide) as u64),
        "FindClose" => match p.find_slot(a[0]) {
            Some(slot) => {
                *slot = None;
                Done::Return(1)
            }
            None => {
                p.win_error = 6;
                Done::Return(0)
            }
        },
        _ => Done::Next,
    }
}
