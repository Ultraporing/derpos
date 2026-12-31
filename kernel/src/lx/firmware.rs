//! `request_firmware` of the drivers (lx/emul/firmware.c): only files of the manifest that the user installed and
//! whose hash is right (`crate::firmware`).

use super::threads::released;
use crate::firmware::{manifest, store};
use crate::println;

/// The longest name a driver asks for.
const MAX_NAME: usize = 128;

/// # Safety
/// `name` points at `length` readable bytes.
unsafe fn text<'a>(name: *const u8, length: usize) -> Option<&'a str> {
    // SAFETY: the caller's promise; the length is bounded here
    let bytes = unsafe { core::slice::from_raw_parts(name, length.min(MAX_NAME + 1)) };
    core::str::from_utf8(bytes).ok().filter(|n| manifest::plain(n))
}

fn absent(name: &str, quiet: bool) {
    if !quiet {
        println!("drivers: firmware {name} is not installed (`firmware` shows what this machine wants)");
    }
}

/// The size of the installed file of this name, or 0: asked before anything is allocated for it.
extern "sysv64" fn dk_firmware_size(name: *const u8, length: usize, quiet: u32) -> usize {
    // SAFETY: the layer passes the driver's string and its length
    let Some(name) = (unsafe { text(name, length) }) else { return 0 };
    let Some(size) = manifest::groups().iter().find_map(|g| g.file(name)).map(|f| f.size) else { return 0 };
    // the disk is waited for without the processor of the modules
    if released(|| store::present(name)) {
        return size;
    }
    absent(name, quiet != 0);
    0
}

/// Copies the installed file into `buffer` of `size` bytes: 0, or -1 if it is not there or was changed.
extern "sysv64" fn dk_firmware_read(name: *const u8, length: usize, buffer: *mut u8, size: usize, quiet: u32) -> i32 {
    // SAFETY: as above
    let Some(name) = (unsafe { text(name, length) }) else { return -1 };
    match released(|| store::load(name)) {
        Some(data) if data.len() == size => {
            // SAFETY: the layer's buffer of `size` bytes, which `data` fills exactly
            unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), buffer, size) };
            0
        }
        _ => {
            absent(name, quiet != 0);
            -1
        }
    }
}

pub fn address(name: &str) -> Option<u64> {
    Some(match name {
        "dk_firmware_size" => dk_firmware_size as *const () as u64,
        "dk_firmware_read" => dk_firmware_read as *const () as u64,
        _ => return None,
    })
}
