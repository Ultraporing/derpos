//! Child processes of 32 bit programs: the functions whose structures or handle pointers are 32 bit. Everything
//! else (starting, waiting, exit codes, ending, what a child inherits) is the 64 bit layer's (`winapi::processes`).

use super::*;
use crate::process::winapi::{Launch, Started};

/// STARTF_USESTDHANDLES
const USE_STD_HANDLES: u32 = 0x100;
/// EXTENDED_STARTUPINFO_PRESENT: a list of the handles to inherit, which 32 bit programs do not have here
const EXTENDED: u64 = 0x8_0000;
/// sizeof(PROCESS_INFORMATION)
const INFORMATION: u64 = 16;
/// ERROR_INVALID_PARAMETER
const INVALID: u32 = 87;

impl Process {
    /// (application, command line, process attributes, thread attributes, inherit, flags, environment, folder,
    /// startup information, &process information)
    fn create_process32(&mut self, wide: bool, args: &[u64; 16]) -> Result<(), u32> {
        let [application, line, _, _, inherit, flags, environment, folder, startup, info, ..] = *args;
        if !self.accessible(info, INFORMATION, true) {
            return Err(INVALID);
        }
        // ignoring the list would give the child more than the program meant to
        if flags & EXTENDED != 0 {
            return Err(super::calls::NOT_SUPPORTED);
        }
        let std = (startup != 0 && self.peek32(startup + 44) & USE_STD_HANDLES != 0)
            .then(|| [56, 60, 64].map(|at| threads::handle(self.peek32(startup + at) as u64)));
        let inherit = inherit != 0;
        let launch = Launch { application, line, inherit, flags, environment, folder, wide, std, handles: None };
        let Started { process, thread, id, tid } = self.launch(&launch)?;
        for (at, value) in [process as u32, thread as u32, id, tid].into_iter().enumerate() {
            self.store_dword(info + at as u64 * 4, value);
        }
        Ok(())
    }

    /// (&read, &write, attributes, size)
    fn create_pipe32(&mut self, args: &[u64; 16]) -> bool {
        let [read, write, attributes, ..] = *args;
        if !self.accessible(read, 4, true) || !self.accessible(write, 4, true) {
            self.set_error(INVALID);
            return false;
        }
        let inherit = attributes != 0 && self.peek32(attributes + 8) != 0;
        let Some([r, w]) = self.pipe_handles(inherit) else { return false };
        self.store_dword(read, r as u32);
        self.store_dword(write, w as u32);
        true
    }

    /// (source process, handle, target process, &new, access, inherit, options)
    fn duplicate_handle32(&mut self, args: &[u64; 16]) -> bool {
        let [from, source, to, target, _, inherit, options, ..] = *args;
        if !self.own_handles_only(threads::handle(from), threads::handle(to)) {
            return false;
        }
        if target != 0 && !self.accessible(target, 4, true) {
            self.set_error(INVALID);
            return false;
        }
        let new = self.duplicate_handle(threads::handle(source), inherit != 0, options & 1 != 0);
        if let Some(new) = new.filter(|_| target != 0) {
            self.store_dword(target, new as u32);
        }
        new.is_some()
    }
}

/// The answer to `name`, or None if it is not one of these. `args` hold the kernel's addresses already.
pub(super) fn call(p: &mut Process, name: &str, args: &[u64; 16]) -> Option<u64> {
    Some(match name {
        "CreateProcessA" | "CreateProcessW" => match p.create_process32(name.ends_with('W'), args) {
            Ok(()) => 1,
            Err(error) => {
                p.set_error(error);
                0
            }
        },
        "CreatePipe" => p.create_pipe32(args) as u64,
        "DuplicateHandle" => p.duplicate_handle32(args) as u64,
        _ => return None,
    })
}
