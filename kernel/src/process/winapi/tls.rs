//! Implicit thread local storage (`__declspec(thread)`) of the program and its DLLs.
//!
//! Every module with a TLS directory gets an index, written to the variable the module reads it from. Each thread has
//! an array of blocks (its TEB points to it, `gs:[0x58]`): a copy of each module's template at that module's index.
//! A DLL loaded later gets its block in the threads that exist already too.

use super::*;
use pecheck::TLS_LIMIT;

/// The arrays have one page.
const MODULES: usize = 128;
/// TLS callbacks of one module; only a bound against hostile files.
const CALLBACKS: u64 = 16;

impl Process {
    /// Takes the TLS directory of the image (`tls`: its address from the image's start, 0: none). The TLS callbacks
    /// are queued to run with the DLLs' `DllMain`.
    pub(super) fn register_tls(&mut self, image: u64, tls: u64) -> Result<(), &'static str> {
        const BAD: &str = "damaged PE file: the thread local storage is broken";
        if tls == 0 {
            return Ok(());
        }
        // IMAGE_TLS_DIRECTORY64, its addresses relocated already: raw data start and end, index, callbacks, zero fill
        let directory = image + tls;
        let start = self.read_qword(directory).map_err(|_| BAD)?;
        let end = self.read_qword(directory + 8).map_err(|_| BAD)?;
        let index = self.read_qword(directory + 16).map_err(|_| BAD)?;
        let callbacks = self.read_qword(directory + 24).map_err(|_| BAD)?;
        let zero = self.read_dword(directory + 32).map_err(|_| BAD)? as u64;
        let data = end.checked_sub(start).ok_or(BAD)?;
        // all modules together: the templates lie in the kernel's memory and every thread gets a copy
        let used: u64 = self.winx.tls_modules.iter().map(|m| m.1).sum();
        if data.saturating_add(zero).saturating_add(used) > TLS_LIMIT {
            return Err(
                "the program's thread local storage is bigger than 16 MiB together, more than DerpOS has room for",
            );
        }
        if self.winx.tls_modules.len() >= MODULES {
            return Err("too many modules with thread local storage");
        }
        let mut template = Vec::new();
        template.try_reserve_exact(data as usize).map_err(|_| "out of memory for thread local storage")?;
        template.resize(data as usize, 0);
        for (i, byte) in template.iter_mut().enumerate() {
            *byte = self.read_byte(start + i as u64).map_err(|_| BAD)?;
        }
        if index != 0 {
            let number = (self.winx.tls_modules.len() as u32).to_le_bytes();
            self.copy_in(index, &number, true, false).map_err(|_| BAD)?;
        }
        self.winx.tls_modules.push((template, data + zero));
        // the threads that run already get their block now; while the program loads there are none
        for array in self.winx.tls_arrays.clone() {
            if let Err(error) = self.tls_block(array, self.winx.tls_modules.len() - 1) {
                self.winx.tls_modules.pop();
                return Err(error);
            }
        }
        for i in 0..CALLBACKS {
            if callbacks == 0 {
                break;
            }
            match self.read_qword(callbacks + i * 8).map_err(|_| BAD)? {
                0 => break,
                function => self.winx.init.push(dllcalls::Notify { function, module: image, main: false }),
            }
        }
        Ok(())
    }

    /// A thread's copy of one module's storage, entered into the thread's array.
    fn tls_block(&mut self, array: u64, module: usize) -> Result<(), &'static str> {
        const NO_ROOM: &str = "out of memory for thread local storage";
        let (template, length) = core::mem::take(&mut self.winx.tls_modules[module]);
        // fresh pages are zero: only the data is copied
        let block = self.mmap(0, length.max(1), 3, 0x22, u64::MAX, 0);
        let done = match u64::try_from(block) {
            Ok(block) => self
                .copy_in(block, &template, true, false)
                .and_then(|()| self.copy_out(array + module as u64 * 8, &block.to_le_bytes())),
            Err(_) => Err(NO_ROOM),
        };
        self.winx.tls_modules[module] = (template, length);
        done
    }

    /// The array of a new thread (the first one too), with a block for every module.
    pub(super) fn tls_thread(&mut self, array: u64) -> Result<(), &'static str> {
        for module in 0..self.winx.tls_modules.len() {
            self.tls_block(array, module)?;
        }
        self.winx.tls_arrays.push(array);
        Ok(())
    }
}
