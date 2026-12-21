//! Attribute lists of CreateProcess (STARTUPINFOEX): InitializeProcThreadAttributeList, UpdateProcThreadAttribute and
//! what the child gets of it. Only PROC_THREAD_ATTRIBUTE_HANDLE_LIST is known: the child inherits just those handles.
//!
//! The list lies in the program's memory: capacity, used, then entries of attribute, value pointer and size.

use super::*;

const HANDLE_LIST: u64 = 0x2_0002;
pub(super) const EXTENDED_STARTUPINFO: u64 = 0x8_0000;
const HEADER: u64 = 16;
const ENTRY: u64 = 24;
const MOST_ENTRIES: u64 = 16;
const MOST_HANDLES: u64 = 64;
const INSUFFICIENT_BUFFER: u32 = 122;

impl Process {
    /// InitializeProcThreadAttributeList(list, count, flags, &size)
    fn init_attributes(&mut self, list: u64, count: u64, size_at: u64) -> bool {
        let count = count & 0xFFFF_FFFF;
        let needed = HEADER + count * ENTRY;
        if count == 0 || count > MOST_ENTRIES || !self.accessible(size_at, 8, true) {
            self.win_error = 87;
            return false;
        }
        let have = self.peek64(size_at);
        self.store_qword(size_at, needed);
        if list == 0 || have < needed {
            self.win_error = INSUFFICIENT_BUFFER;
            return false;
        }
        if !self.accessible(list, needed, true) {
            self.win_error = 87;
            return false;
        }
        self.store_dword(list, count as u32);
        self.store_dword(list + 4, 0);
        true
    }

    /// UpdateProcThreadAttribute(list, flags, attribute, value, size, previous, return size)
    fn update_attributes(&mut self, rsp: u64, a: [u64; 4]) -> bool {
        let size = self.stack_argument(rsp, 0);
        let (capacity, used) = (u64::from(self.peek32(a[0])), u64::from(self.peek32(a[0].wrapping_add(4))));
        let known = a[2] & 0xFFFF_FFFF == HANDLE_LIST;
        let room =
            used < capacity && capacity <= MOST_ENTRIES && self.accessible(a[0], HEADER + capacity * ENTRY, true);
        if !known || !room || a[3] == 0 || size > MOST_HANDLES * 8 {
            self.win_error = 87;
            return false;
        }
        let at = a[0] + HEADER + used * ENTRY;
        self.store_qword(at, HANDLE_LIST);
        self.store_qword(at + 8, a[3]);
        self.store_qword(at + 16, size);
        self.store_dword(a[0] + 4, used as u32 + 1);
        true
    }

    /// The handles the child may inherit, if the call named some: checked now, they must exist and be inheritable.
    pub(super) fn handle_list(&mut self, flags: u64, startup: u64) -> Result<Option<Vec<u64>>, u32> {
        let extended = flags & EXTENDED_STARTUPINFO != 0 && startup != 0 && self.peek32(startup) as u64 >= 112;
        let list = if extended { self.peek64(startup + 104) } else { 0 };
        if list == 0 {
            return Ok(None);
        }
        let (capacity, used) = (u64::from(self.peek32(list)), u64::from(self.peek32(list + 4)));
        if capacity > MOST_ENTRIES || used > capacity || !self.accessible(list, HEADER + capacity * ENTRY, false) {
            return Err(87);
        }
        let mut handles = Vec::new();
        for i in 0..used {
            let at = list + HEADER + i * ENTRY;
            if self.peek64(at) != HANDLE_LIST {
                continue;
            }
            let (value, size) = (self.peek64(at + 8), self.peek64(at + 16));
            if size % 8 != 0 || size > MOST_HANDLES * 8 || !self.accessible(value, size, false) {
                return Err(87);
            }
            for n in 0..size / 8 {
                let handle = self.peek64(value + n * 8);
                match self.descriptor_of(handle) {
                    Some(d) if d < 3 || self.inherits(d) => handles.push(handle),
                    _ => return Err(87),
                }
            }
        }
        Ok(Some(handles))
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    match name {
        "InitializeProcThreadAttributeList" => Done::Return(p.init_attributes(a[0], a[1], a[3]) as u64),
        "UpdateProcThreadAttribute" => Done::Return(p.update_attributes(rsp, a) as u64),
        "DeleteProcThreadAttributeList" => Done::Return(0),
        _ => Done::Next,
    }
}
