//! The memory of a stopped tracee, through its page tables: only what the tracee itself has mapped, never the
//! kernel's (the addresses are of its own window). Writing works on read only pages of its own (breakpoints in
//! code); not on shared memory or a device's that it may not write itself.

use super::*;

impl Process {
    /// Copies between `buffer` and the tracee's memory at `address`; false if any of it is not there. The caller
    /// holds the tracee's process lock. With `force` (`ptrace`, `/proc/<pid>/mem`) the rights of a page do not
    /// count; without (`process_vm_readv`/`writev`) they do, as for the program itself.
    pub(in crate::process) fn trace_copy(
        tracee: &mut Process,
        mut address: u64,
        buffer: &mut [u8],
        write: bool,
        force: bool,
    ) -> bool {
        if tracee.compat_root != 0 {
            if address >= elf32::WINDOW32 {
                return false;
            }
            address += BASE;
        }
        let mut done = 0;
        while done < buffer.len() {
            let Some(at) = address.checked_add(done as u64) else { return false };
            let offset = at % PAGE;
            let length = (buffer.len() - done).min((PAGE - offset) as usize);
            let Some(entry) = tracee.mapped(at - offset) else { return false };
            if !force && (entry & USER == 0 || write && entry & WRITABLE == 0) {
                return false;
            }
            // a driver may take its memory back while this looks at the frame (Linux: EIO for PFN mappings)
            if entry & crate::process::revoke::REVOCABLE != 0 {
                return false;
            }
            if write && entry & WRITABLE == 0 && entry & (ALIAS | DEVICE | DEVICE_RO) != 0 {
                return false;
            }
            let physical = phys::ptr::<u8>((entry & ADDRESS) + offset);
            let part = &mut buffer[done..done + length];
            // SAFETY: a frame that the tracee has mapped, seen through the physical map
            unsafe {
                if write {
                    core::ptr::copy_nonoverlapping(part.as_ptr(), physical, length);
                } else {
                    core::ptr::copy_nonoverlapping(physical, part.as_mut_ptr(), length);
                }
            }
            done += length;
        }
        true
    }
}
