//! What programs ask about names and volumes: the path behind a handle, long and short names, `SearchPath`, the
//! volume of a path. And the file functions DerpOS does not have, which fail as they do on a volume without them.

use super::*;
use alloc::format;

const INVALID_FUNCTION: u32 = 1;
const FILE_NOT_FOUND: u32 = 2;
const PATH_NOT_FOUND: u32 = 3;
const INVALID_HANDLE_ERROR: u32 = 6;
const NOT_SUPPORTED: u32 = 50;
const INVALID_PARAMETER: u32 = 87;
/// The longest path that is looked at.
const PATH_LIMIT: u64 = 4096;
/// The most folders of `PATH` that `SearchPath` looks in: each is a listing of a volume the program named.
const SEARCHED: usize = 64;

impl Process {
    fn arg_text(&mut self, address: u64, wide: bool) -> Option<String> {
        if wide { self.wide(address, PATH_LIMIT) } else { self.cstr(address, PATH_LIMIT) }
    }

    /// The length written without the NUL; the length needed with it if the buffer is too small.
    fn give_path(&mut self, wide: bool, buffer: u64, size: u64, text: &str) -> u64 {
        self.put_chars(wide, buffer, size & 0xFFFF_FFFF, text)
    }

    /// `GetFinalPathNameByHandle(file, buffer, size, flags)`: `\\?\X:\...`, or the path without the drive.
    fn final_path(&mut self, wide: bool, [handle, buffer, size, flags]: [u64; 4]) -> u64 {
        let found = self.descriptor_of(handle).filter(|&d| d >= 3);
        let Some(path) = found.and_then(|d| self.file(d)).filter(|f| f.pipe.is_none()).map(|f| f.path.clone()) else {
            self.set_error(INVALID_HANDLE_ERROR);
            return 0;
        };
        let name = self.installation().windows_name(&path);
        let name = match flags & 7 {
            0 => format!("\\\\?\\{name}"),
            4 => String::from(name.get(2..).unwrap_or("\\")),
            _ => {
                self.set_error(PATH_NOT_FOUND);
                return 0;
            }
        };
        self.give_path(wide, buffer, size, &name)
    }

    /// `GetLongPathName` and `GetShortPathName`: there are no short names, so an existing path is its own answer.
    fn same_path(&mut self, wide: bool, [from, buffer, size, _]: [u64; 4]) -> u64 {
        let Some(name) = self.arg_text(from, wide).filter(|n| !n.is_empty()) else {
            self.set_error(INVALID_PARAMETER);
            return 0;
        };
        let path = self.user_path(&name, true);
        // a root has no folder to be listed in
        if !name.ends_with([':', '\\', '/']) && self.lookup(&path).is_err() {
            self.set_error(FILE_NOT_FOUND);
            return 0;
        }
        self.give_path(wide, buffer, size, &name)
    }

    /// The folders `SearchPath` looks in without a list of its own: the program's, the current one and `PATH`.
    fn search_folders(&mut self) -> Vec<String> {
        let program = self.winx.folder.clone();
        let mut folders = Vec::new();
        let own = self.installation().windows_name(if program.is_empty() { "." } else { &program });
        folders.push(own);
        folders.push(self.current_folder());
        let path = self.variable("PATH").unwrap_or_default();
        folders.extend(path.split(';').filter(|f| !f.is_empty()).map(String::from));
        folders.truncate(SEARCHED);
        folders
    }

    /// `SearchPath(folders, file, extension, size, buffer, &file part)`.
    fn search_path(&mut self, wide: bool, [list, file, extension, size]: [u64; 4], rsp: u64) -> u64 {
        let (buffer, part) = (self.stack_argument(rsp, 0), self.stack_argument(rsp, 1));
        let Some(mut name) = self.arg_text(file, wide).filter(|n| !n.is_empty()) else {
            self.set_error(INVALID_PARAMETER);
            return 0;
        };
        let last = name.rfind(['/', '\\']).map_or(0, |at| at + 1);
        if extension != 0 && !name[last..].contains('.') {
            name.push_str(&self.arg_text(extension, wide).unwrap_or_default());
        }
        let full = name.starts_with(['/', '\\']) || name.get(1..2) == Some(":");
        let folders = if full {
            alloc::vec![String::new()]
        } else if list != 0 {
            let list = self.arg_text(list, wide).unwrap_or_default();
            list.split(';').filter(|f| !f.is_empty()).take(SEARCHED).map(String::from).collect()
        } else {
            self.search_folders()
        };
        for folder in folders {
            let joined = if full { name.clone() } else { format!("{}\\{name}", folder.trim_end_matches(['\\', '/'])) };
            let path = self.user_path(&joined, true);
            if !matches!(self.lookup(&path), Ok((b'f', _))) {
                continue;
            }
            let (found, _) = self.full_path(&joined);
            let written = self.give_path(wide, buffer, size, &found);
            if part != 0 && written < size & 0xFFFF_FFFF {
                let before = found.rfind('\\').map_or(0, |at| at + 1);
                let units = if wide { found[..before].encode_utf16().count() * 2 } else { before };
                self.store_qword(part, buffer + units as u64);
            }
            return written;
        }
        self.set_error(FILE_NOT_FOUND);
        0
    }

    /// The letter a root or path names (of the system volume without one), if this Windows has such a drive.
    fn drive_of(&mut self, path: &str) -> Option<char> {
        let letter = match path.as_bytes() {
            [letter, b':', ..] => (*letter as char).to_ascii_uppercase(),
            _ => self.current_folder().chars().next()?,
        };
        let known = letter.is_ascii_uppercase() && self.drive_mask() >> (letter as u32 - 'A' as u32) & 1 != 0;
        known.then_some(letter)
    }

    /// `GetVolumeInformation(root, label, size, &serial, &component length, &flags, file system, size)`. Every drive
    /// presents itself as NTFS without a label.
    fn volume_information(&mut self, wide: bool, [root, label, label_size, serial]: [u64; 4], rsp: u64) -> bool {
        let root = if root == 0 { Some(String::new()) } else { self.arg_text(root, wide) };
        if root.and_then(|r| self.drive_of(&r)).is_none() {
            self.set_error(PATH_NOT_FOUND);
            return false;
        }
        let [component, flags, system, system_size] = [0, 1, 2, 3].map(|n| self.stack_argument(rsp, n));
        if label != 0 && label_size & 0xFFFF_FFFF != 0 {
            self.put_chars(wide, label, label_size & 0xFFFF_FFFF, "");
        }
        self.store_dword(serial, 0x4452_5031);
        self.store_dword(component, 255);
        // the case of names is kept, names are Unicode
        self.store_dword(flags, 0x2 | 0x4);
        if system != 0 {
            self.put_chars(wide, system, system_size & 0xFFFF_FFFF, "NTFS");
        }
        true
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let wide = name.ends_with('W');
    let fail = |p: &mut Process, error: u32, result: u64| {
        p.set_error(error);
        Done::Return(result)
    };
    match name {
        "GetFinalPathNameByHandleA" | "GetFinalPathNameByHandleW" => Done::Return(p.final_path(wide, a)),
        "GetLongPathNameA" | "GetLongPathNameW" | "GetShortPathNameA" | "GetShortPathNameW" => {
            Done::Return(p.same_path(wide, a))
        }
        "SearchPathA" | "SearchPathW" => Done::Return(p.search_path(wide, a, rsp)),
        "GetVolumeInformationA" | "GetVolumeInformationW" => Done::Return(p.volume_information(wide, a, rsp) as u64),
        // GetVolumePathName(file, buffer, size): the root of its drive
        "GetVolumePathNameA" | "GetVolumePathNameW" => {
            let path = p.arg_text(a[0], wide).unwrap_or_default();
            let Some(letter) = p.drive_of(&path) else { return fail(p, PATH_NOT_FOUND, 0) };
            let root = format!("{letter}:\\");
            if p.put_chars(wide, a[1], a[2] & 0xFFFF_FFFF, &root) != root.len() as u64 {
                return fail(p, 206, 0);
            }
            Done::Return(1)
        }
        // links, device requests and folder notifications are not there
        "CreateHardLinkA"
        | "CreateHardLinkW"
        | "CreateSymbolicLinkA"
        | "CreateSymbolicLinkW"
        | "DeviceIoControl"
        | "ReadDirectoryChangesW" => fail(p, INVALID_FUNCTION, 0),
        // no list of other programs is given: INVALID_HANDLE_VALUE
        "CreateToolhelp32Snapshot" => fail(p, NOT_SUPPORTED, u64::MAX),
        _ => Done::Next,
    }
}
