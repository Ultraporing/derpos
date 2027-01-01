//! What the layer extension for NVIDIA's modules (lx/gpu/nv_*.c, #328) asks of DerpOS: files by path, the pages of
//! the calling program held in place while a device may reach them, and the picture the firmware set up.

use super::threads::released;
use crate::files::Files;
use crate::sync::Lock;
use crate::{mem, paging, phys, process};
use alloc::collections::BTreeMap;

/// The longest path a driver names, and the most bytes of one read or write.
const MAX_PATH: usize = 256;
const MAX_IO: usize = 1 << 20;
const ENOENT: i64 = -2;
const EIO: i64 = -5;
const EINVAL: i64 = -22;

/// # Safety
/// `name` points at `length` readable bytes.
unsafe fn path<'a>(name: *const u8, length: usize) -> Option<&'a str> {
    if length == 0 || length > MAX_PATH {
        return None;
    }
    // SAFETY: the caller's promise; the length is bounded above
    let bytes = unsafe { core::slice::from_raw_parts(name, length) };
    core::str::from_utf8(bytes).ok().filter(|p| p.starts_with('/') && !p.contains('\0'))
}

/// The size of the file at `name`, or -errno. Folders are no files here.
extern "sysv64" fn dk_file_size(name: *const u8, length: usize) -> i64 {
    // SAFETY: the layer passes the driver's string and its length
    let Some(path) = (unsafe { path(name, length) }) else { return EINVAL };
    released(|| match Files::new().for_program(|f| f.stat(path)) {
        Ok(entry) if matches!(entry.kind, crate::fs::Kind::File) => i64::try_from(entry.size).unwrap_or(EINVAL),
        _ => ENOENT,
    })
}

/// Reads up to `count` bytes at `offset`; how many, or -errno.
extern "sysv64" fn dk_file_read(name: *const u8, length: usize, offset: u64, buffer: *mut u8, count: usize) -> i64 {
    // SAFETY: as above
    let Some(path) = (unsafe { path(name, length) }) else { return EINVAL };
    // SAFETY: the layer's buffer of `count` bytes
    let out = unsafe { core::slice::from_raw_parts_mut(buffer, count.min(MAX_IO)) };
    released(|| Files::new().for_program(|f| f.read_at(path, offset, out)).map_or(EIO, |n| n as i64))
}

/// Writes `count` bytes at `offset` as a program could (DerpOS's own files stay closed); how many, or -errno.
extern "sysv64" fn dk_file_write(name: *const u8, length: usize, offset: u64, data: *const u8, count: usize) -> i64 {
    // SAFETY: as above
    let Some(path) = (unsafe { path(name, length) }) else { return EINVAL };
    let count = count.min(MAX_IO);
    // SAFETY: the layer's buffer of `count` bytes
    let data = unsafe { core::slice::from_raw_parts(data, count) };
    released(|| Files::new().for_program(|f| f.write_at(path, offset, data)).map_or(EIO, |()| count as i64))
}

/// Cuts or extends the file, which is made if it is not there; 0 or -errno.
extern "sysv64" fn dk_file_truncate(name: *const u8, length: usize, size: u64) -> i64 {
    // SAFETY: as above
    let Some(path) = (unsafe { path(name, length) }) else { return EINVAL };
    if size > mem::file_limit() {
        return EINVAL;
    }
    released(|| {
        Files::new().for_program(|f| {
            if f.stat(path).is_err() && f.write(path, &[]).is_err() {
                return EIO;
            }
            f.set_len(path, size).map_or(EIO, |()| 0)
        })
    })
}

/// Frames a driver holds: how often, and whether their owner gave them back meanwhile.
static PINS: Lock<BTreeMap<u64, (u32, bool)>> = Lock::new(BTreeMap::new());

fn pin(frame: u64) -> bool {
    let mut pins = PINS.lock();
    let entry = pins.entry(frame).or_insert((0, false));
    let Some(count) = entry.0.checked_add(1) else { return false };
    entry.0 = count;
    true
}

/// `mem::free_frame` asks: a held frame stays out of the heap until the last hold ends.
pub fn keeps(frame: u64) -> bool {
    PINS.lock().get_mut(&frame).is_some_and(|entry| {
        entry.1 = true;
        true
    })
}

/// Holds the frame of the page at `address` of `mm`'s program (0: the calling one;
/// with the right to write it if `write` is set) and
/// makes its `struct page` usable; the physical address, or 0.
extern "sysv64" fn dk_user_pin(mm: u64, address: u64, write: u32, struct_size: usize) -> u64 {
    if struct_size > 256 || address % 4096 != 0 {
        return 0;
    }
    process::with_page(mm, address, write != 0, |seen| {
        let frame = phys::of(seen as *const u8);
        let first = paging::VMEMMAP + frame / 4096 * struct_size as u64;
        (frame != 0 && paging::back_vmemmap(first, first + struct_size as u64) && pin(frame)).then_some(frame)
    })
    .unwrap_or(0)
}

extern "sysv64" fn dk_user_unpin(frame: u64) {
    let free = {
        let mut pins = PINS.lock();
        let Some(entry) = pins.get_mut(&frame) else { return };
        entry.0 -= 1;
        if entry.0 > 0 {
            return;
        }
        pins.remove(&frame).is_some_and(|(_, given_back)| given_back)
    };
    if free {
        // SAFETY: its owner freed it while it was held; `free_frame` returned it to nobody then
        unsafe { mem::free_frame(frame) }
    }
}

/// `struct dk_screen`
#[repr(C)]
struct Screen {
    base: u64,
    width: u32,
    height: u32,
    pitch: u32,
}

/// The picture the firmware set up (which an NVIDIA card may show from its own memory); 0, or -1 without one.
extern "sysv64" fn dk_screen(out: *mut Screen) -> i32 {
    let Some((at, width, height, stride)) = crate::console::firmware_screen() else { return -1 };
    let screen =
        Screen { base: phys::virt_to_phys(at), width: width as u32, height: height as u32, pitch: stride as u32 * 4 };
    // SAFETY: the layer passes a `struct dk_screen`
    unsafe { out.write(screen) };
    0
}

pub fn address(name: &str) -> Option<u64> {
    Some(match name {
        "dk_file_size" => dk_file_size as *const () as u64,
        "dk_file_read" => dk_file_read as *const () as u64,
        "dk_file_write" => dk_file_write as *const () as u64,
        "dk_file_truncate" => dk_file_truncate as *const () as u64,
        "dk_user_pin" => dk_user_pin as *const () as u64,
        "dk_user_unpin" => dk_user_unpin as *const () as u64,
        "dk_screen" => dk_screen as *const () as u64,
        _ => return None,
    })
}
