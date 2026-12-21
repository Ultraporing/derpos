//! The environment variables and the current folder of a program (#92). Both belong to the process: the first time
//! they are needed the environment is filled from the installation's variables (`paths.rs`), after that it is the
//! program's own list. A child gets a copy of its parent's, or the block it was started with, and so a current folder
//! from its parent or from the `CreateProcess` call. Nothing is shared afterwards.

use super::*;
use alloc::format;

/// Variables and bytes of text one process may hold: the list lives in kernel memory, so it is capped.
const MAX_VARIABLES: usize = 512;
const MAX_UNITS: usize = 64 * 1024;
const FILE_NOT_FOUND: u32 = 2;
const NOT_A_DIRECTORY: u32 = 267;
const NOT_ENOUGH_MEMORY: u32 = 8;
const INVALID_PARAMETER: u32 = 87;

fn units(list: &[(String, String)]) -> usize {
    list.iter().map(|(n, v)| n.encode_utf16().count() + v.encode_utf16().count() + 2).sum()
}

/// The components of a Windows path with `.` and `..` resolved; `..` at the root stays there.
fn normalize(parts: impl Iterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in parts {
        match part.as_str() {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            _ => out.push(part),
        }
    }
    out
}

impl Process {
    fn environment(&mut self) -> &mut Vec<(String, String)> {
        if self.winx.env.is_none() {
            let all = self.installation().all();
            self.winx.env = Some(all);
        }
        self.winx.env.as_mut().unwrap_or_else(|| unreachable!())
    }

    /// An environment variable of this program: its own list, case does not matter.
    pub(super) fn variable(&mut self, name: &str) -> Option<String> {
        self.environment().iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone())
    }

    /// `SetEnvironmentVariable`: sets, or with `None` removes. The error is a Windows error code.
    pub(super) fn set_variable(&mut self, name: &str, value: Option<&str>) -> Result<(), u32> {
        // a name may start with '=' (the per drive folders), but holds no other
        if name.is_empty() || name.chars().skip(1).any(|c| c == '=') {
            return Err(INVALID_PARAMETER);
        }
        let mut list = self.environment().clone();
        let at = list.iter().position(|(n, _)| n.eq_ignore_ascii_case(name));
        match (at, value) {
            (Some(i), Some(v)) => list[i].1 = String::from(v),
            (Some(i), None) => {
                list.remove(i);
            }
            (None, Some(v)) => list.push((String::from(name), String::from(v))),
            (None, None) => return Ok(()), // as on Windows: removing what is not there is no error
        }
        if list.len() > MAX_VARIABLES || units(&list) > MAX_UNITS {
            return Err(NOT_ENOUGH_MEMORY);
        }
        *self.environment() = list;
        Ok(())
    }

    /// The environment as a block: `NAME=value` and a NUL for each, sorted as Windows does, and a last NUL.
    pub(super) fn environment_block(&mut self) -> Vec<u16> {
        let mut list = self.environment().clone();
        list.sort_by_key(|(n, _)| n.to_ascii_uppercase());
        let mut block: Vec<u16> = Vec::new();
        for (name, value) in &list {
            block.extend(name.encode_utf16().chain([u16::from(b'=')]).chain(value.encode_utf16()).chain([0]));
        }
        block.extend([0, 0].iter().take(if block.is_empty() { 2 } else { 1 }));
        block
    }

    /// The environment of a child started with the block at `address` (UTF-16 or bytes): the list it holds.
    pub(super) fn parse_environment(&mut self, address: u64, wide: bool) -> Result<Vec<(String, String)>, u32> {
        let size = if wide { 2 } else { 1 };
        let mut list: Vec<(String, String)> = Vec::new();
        let mut entry: Vec<u16> = Vec::new();
        for i in 0..MAX_UNITS as u64 {
            let first = address.checked_add(i * size).ok_or(INVALID_PARAMETER)?;
            let mut unit = 0u16;
            for byte in 0..size {
                let physical = self.translate(first + byte, false).ok_or(INVALID_PARAMETER)?;
                unit |= u16::from(unsafe { (physical as *const u8).read() }) << (8 * byte);
            }
            if unit != 0 {
                entry.push(unit);
                continue;
            }
            if entry.is_empty() {
                return Ok(list); // the empty entry that ends the block
            }
            let text =
                if wide { String::from_utf16_lossy(&entry) } else { entry.iter().map(|&u| u as u8 as char).collect() };
            entry.clear();
            // a name may start with '=' (the per drive folders): the first '=' after that ends it
            let Some(split) = text[text.chars().next().map_or(0, char::len_utf8)..].find('=') else { continue };
            let split = split + text.chars().next().map_or(0, char::len_utf8);
            let (name, value) = (&text[..split], &text[split + 1..]);
            match list.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
                Some(found) => found.1 = String::from(value),
                None => list.push((String::from(name), String::from(value))),
            }
            if list.len() > MAX_VARIABLES {
                return Err(NOT_ENOUGH_MEMORY);
            }
        }
        Err(NOT_ENOUGH_MEMORY) // no end in sight
    }

    /// `GetEnvironmentStringsW`: a copy of the block in the heap.
    pub(super) fn environment_strings(&mut self) -> u64 {
        let block = self.environment_block();
        let at = self.heap_alloc(block.len() as u64 * 2 + 2);
        if at != 0 && self.accessible(at, block.len() as u64 * 2, true) {
            for (i, u) in block.iter().enumerate() {
                unsafe { (at as *mut u16).add(i).write_unaligned(*u) }
            }
        }
        at
    }

    /// The current folder as a Windows path with its drive letter; the root of C: as long as none was set.
    pub(super) fn current_folder(&self) -> String {
        self.winx.cwd.clone().unwrap_or_else(|| String::from("C:\\"))
    }

    /// `name` (a folder, absolute or relative to the current one) as a full Windows path, `\` after the drive, none at
    /// the end except for a root.
    fn full_folder(&self, name: &str) -> Result<String, u32> {
        let name = name.replace('/', "\\");
        let name = name.strip_prefix("\\\\?\\").unwrap_or(&name);
        if name.starts_with("\\\\") {
            return Err(FILE_NOT_FOUND); // network names are not there
        }
        let current = self.current_folder();
        let (drive, rest) = match name.split_once(':') {
            Some((d, r)) if d.len() == 1 && d.as_bytes()[0].is_ascii_alphabetic() => (d.to_ascii_uppercase(), r),
            Some(_) => return Err(FILE_NOT_FOUND),
            None => (String::from(&current[..1]), name),
        };
        let in_current = current[..1].eq_ignore_ascii_case(&drive);
        let base: &str = if rest.starts_with('\\') || !in_current { "" } else { &current[3..] };
        let parts = base.split('\\').chain(rest.split('\\')).map(String::from);
        Ok(format!("{drive}:\\{}", normalize(parts).join("\\")))
    }

    /// The path of the folder `name` as the file server has it, if there is one.
    pub(super) fn check_folder(&mut self, name: &str) -> Result<String, u32> {
        let full = self.full_folder(name)?;
        if full.len() > 3 {
            let path = self.dos_path(&full, true);
            match self.lookup(&path) {
                Ok((b'd', _)) => {}
                Ok(_) => return Err(NOT_A_DIRECTORY),
                Err(error) => return Err(fileops::windows_error(error)),
            }
        }
        Ok(full)
    }

    /// `SetCurrentDirectory`, and the folder a child is started in.
    pub(super) fn set_current_folder(&mut self, name: &str) -> Result<(), u32> {
        let full = self.check_folder(name)?;
        self.winx.cwd = Some(full);
        Ok(())
    }

    /// A path of the program for the file server: relative names start in the current folder if it was set.
    pub(super) fn user_path(&mut self, path: &str, asking: bool) -> String {
        let relative = !path.starts_with(['/', '\\']) && !path.get(1..2).is_some_and(|c| c == ":");
        match &self.winx.cwd {
            Some(cwd) if relative => {
                let joined = format!("{}\\{path}", cwd.trim_end_matches('\\'));
                self.dos_path(&joined, asking)
            }
            _ => self.dos_path(path, asking),
        }
    }

    /// Hands what a child starts with to it: the environment and the folder.
    pub(super) fn start_environment(&mut self, child: &mut Process, environment: Option<Vec<(String, String)>>) {
        child.winx.env = Some(environment.unwrap_or_else(|| self.environment().clone()));
        child.winx.cwd = self.winx.cwd.clone();
    }
}
