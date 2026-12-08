//! The functions modules call (lx/derp.h).

use alloc::alloc::{Layout, alloc_zeroed, dealloc};

/// In front of each allocation: its size, so that `dk_free` needs only the pointer.
const HEADER: usize = 16;

extern "sysv64" fn dk_log(text: *const u8, length: usize) {
    // SAFETY: the module's promise; drivers are kernel code
    let bytes = unsafe { core::slice::from_raw_parts(text, length.min(1024)) };
    crate::println!("{}", alloc::string::String::from_utf8_lossy(bytes));
}

extern "sysv64" fn dk_alloc(size: usize) -> *mut u8 {
    let Some(layout) = size.checked_add(HEADER).and_then(|n| Layout::from_size_align(n, HEADER).ok()) else {
        return core::ptr::null_mut();
    };
    // SAFETY: the layout has a non-zero size
    let start = unsafe { alloc_zeroed(layout) };
    if start.is_null() {
        return start;
    }
    // SAFETY: the header lies within the allocation
    unsafe {
        start.cast::<usize>().write(size);
        start.add(HEADER)
    }
}

extern "sysv64" fn dk_free(memory: *mut u8) {
    if memory.is_null() {
        return;
    }
    // SAFETY: `memory` came from `dk_alloc`, so the header is in front of it
    unsafe {
        let start = memory.sub(HEADER);
        let size = start.cast::<usize>().read();
        dealloc(start, Layout::from_size_align_unchecked(size + HEADER, HEADER));
    }
}

pub fn address(name: &str) -> Option<u64> {
    Some(match name {
        "dk_log" => dk_log as *const () as u64,
        "dk_alloc" => dk_alloc as *const () as u64,
        "dk_free" => dk_free as *const () as u64,
        _ => return None,
    })
}
