//! The functions that change a path where it lies, and the two that ask the file system.

use crate::path::{arguments, drive_letter, extension, file_name, root};
use crate::text::{MAX_PATH, Unit, is, text};

/// Keeps `length` units of the path from `start` on, moved to the front.
///
/// # Safety
/// `path` holds at least `start + length + 1` units.
unsafe fn keep<U: Unit>(path: *mut U, start: usize, length: usize) {
    unsafe {
        core::ptr::copy(path.add(start), path, length);
        *path.add(length) = U::of(0);
    }
}

unsafe fn remove_file_spec<U: Unit>(path: *mut U) -> i32 {
    let p = unsafe { text(path) };
    let kept = if p.len() >= 2 && is(p[0], b'\\') && is(p[1], b'\\') { 2 } else { root(p) };
    if path.is_null() || p.len() <= kept {
        return 0;
    }
    let cut = p.iter().rposition(|&c| is(c, b'\\')).map_or(kept, |at| at.max(kept));
    let changed = cut < p.len();
    unsafe { *path.add(cut) = U::of(0) };
    changed as i32
}

unsafe fn remove_extension<U: Unit>(path: *mut U) {
    if !path.is_null() {
        let at = extension(unsafe { text(path) });
        unsafe { *path.add(at) = U::of(0) };
    }
}

unsafe fn strip_path<U: Unit>(path: *mut U) {
    if !path.is_null() {
        let p = unsafe { text(path) };
        let (start, length) = (file_name(p), p.len());
        unsafe { keep(path, start, length - start) };
    }
}

unsafe fn strip_to_root<U: Unit>(path: *mut U) -> i32 {
    if path.is_null() {
        return 0;
    }
    let n = root(unsafe { text(path) });
    unsafe { *path.add(n) = U::of(0) };
    (n > 0) as i32
}

unsafe fn remove_blanks<U: Unit>(path: *mut U) {
    if path.is_null() {
        return;
    }
    let p = unsafe { text(path) };
    let start = p.iter().position(|&c| !is(c, b' ')).unwrap_or(p.len());
    let end = p.iter().rposition(|&c| !is(c, b' ')).map_or(start, |at| at + 1);
    unsafe { keep(path, start, end - start) };
}

unsafe fn unquote<U: Unit>(path: *mut U) -> i32 {
    let p = unsafe { text(path) };
    let length = p.len();
    if length < 2 || !is(p[0], b'"') || !is(p[length - 1], b'"') {
        return 0;
    }
    unsafe { keep(path, 1, length - 2) };
    1
}

unsafe fn quote<U: Unit>(path: *mut U) -> i32 {
    let p = unsafe { text(path) };
    let length = p.len();
    if length + 2 >= MAX_PATH || !p.iter().any(|&c| is(c, b' ')) {
        return 0;
    }
    unsafe {
        core::ptr::copy(path, path.add(1), length);
        *path = U::of(b'"' as u32);
        *path.add(length + 1) = U::of(b'"' as u32);
        *path.add(length + 2) = U::of(0);
    }
    1
}

unsafe fn remove_arguments<U: Unit>(path: *mut U) {
    let p = unsafe { text(path) };
    let at = arguments(p);
    // the space in front of the arguments, and any the path ends with
    let mut end = if at < p.len() { at - 1 } else { p.len() };
    while end > 0 && is(p[end - 1], b' ') {
        end -= 1;
    }
    if !path.is_null() {
        unsafe { *path.add(end) = U::of(0) };
    }
}

/// The end of the path with a backslash there; null if it does not fit.
unsafe fn add_backslash<U: Unit>(path: *mut U) -> *mut U {
    if path.is_null() {
        return path;
    }
    let p = unsafe { text(path) };
    let mut length = p.len();
    if length > 0 && !is(p[length - 1], b'\\') {
        if length + 1 >= MAX_PATH {
            return core::ptr::null_mut();
        }
        unsafe {
            *path.add(length) = U::of(b'\\' as u32);
            *path.add(length + 1) = U::of(0);
        }
        length += 1;
    }
    unsafe { path.add(length) }
}

/// Removes a trailing backslash unless the path is a root; returns where the last character was.
unsafe fn remove_backslash<U: Unit>(path: *mut U) -> *mut U {
    if path.is_null() {
        return path;
    }
    let p = unsafe { text(path) };
    let Some(last) = p.len().checked_sub(1) else { return path };
    let a_root = last == 0 || (p.len() == 2 && is(p[0], b'\\')) || (p.len() == 3 && drive_letter(p) && is(p[2], b'\\'));
    if is(p[last], b'\\') && !a_root {
        unsafe { *path.add(last) = U::of(0) };
    }
    unsafe { path.add(last) }
}

/// Puts `new` at `at` of the path if the result fits a path buffer.
unsafe fn put_extension<U: Unit>(path: *mut U, at: usize, new: &[U]) -> i32 {
    if path.is_null() || at + new.len() >= MAX_PATH {
        return 0;
    }
    unsafe {
        core::ptr::copy(new.as_ptr(), path.add(at), new.len());
        *path.add(at + new.len()) = U::of(0);
    }
    1
}

unsafe fn rename_extension<U: Unit>(path: *mut U, new: *const U) -> i32 {
    let at = extension(unsafe { text(path) });
    unsafe { put_extension(path, at, text(new)) }
}

unsafe fn add_extension<U: Unit>(path: *mut U, new: *const U) -> i32 {
    let p = unsafe { text(path) };
    let length = p.len();
    if extension(p) != length {
        return 0;
    }
    unsafe { put_extension(path, length, text(new)) }
}

/// Exports a generic function on one path as `...A` and `...W`.
macro_rules! one {
    ($a:ident $w:ident $f:ident -> $result:ty) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "system" fn $a(path: *mut u8) -> $result {
            unsafe { $f(path) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "system" fn $w(path: *mut u16) -> $result {
            unsafe { $f(path) }
        }
    };
}

one!(PathRemoveFileSpecA PathRemoveFileSpecW remove_file_spec -> i32);
one!(PathRemoveExtensionA PathRemoveExtensionW remove_extension -> ());
one!(PathStripPathA PathStripPathW strip_path -> ());
one!(PathStripToRootA PathStripToRootW strip_to_root -> i32);
one!(PathRemoveBlanksA PathRemoveBlanksW remove_blanks -> ());
one!(PathUnquoteSpacesA PathUnquoteSpacesW unquote -> i32);
one!(PathQuoteSpacesA PathQuoteSpacesW quote -> i32);
one!(PathRemoveArgsA PathRemoveArgsW remove_arguments -> ());

macro_rules! two {
    ($a:ident $w:ident $f:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "system" fn $a(path: *mut u8, new: *const u8) -> i32 {
            unsafe { $f(path, new) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "system" fn $w(path: *mut u16, new: *const u16) -> i32 {
            unsafe { $f(path, new) }
        }
    };
}

two!(PathRenameExtensionA PathRenameExtensionW rename_extension);
two!(PathAddExtensionA PathAddExtensionW add_extension);

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathAddBackslashA(path: *mut u8) -> *mut u8 {
    unsafe { add_backslash(path) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathAddBackslashW(path: *mut u16) -> *mut u16 {
    unsafe { add_backslash(path) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathRemoveBackslashA(path: *mut u8) -> *mut u8 {
    unsafe { remove_backslash(path) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathRemoveBackslashW(path: *mut u16) -> *mut u16 {
    unsafe { remove_backslash(path) }
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetFileAttributesA(path: *const u8) -> u32;
    fn GetFileAttributesW(path: *const u16) -> u32;
}

const NO_ATTRIBUTES: u32 = u32::MAX;
const DIRECTORY: u32 = 0x10;

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathFileExistsA(path: *const u8) -> i32 {
    (!path.is_null() && unsafe { GetFileAttributesA(path) } != NO_ATTRIBUTES) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathFileExistsW(path: *const u16) -> i32 {
    (!path.is_null() && unsafe { GetFileAttributesW(path) } != NO_ATTRIBUTES) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathIsDirectoryA(path: *const u8) -> i32 {
    let found = if path.is_null() { NO_ATTRIBUTES } else { unsafe { GetFileAttributesA(path) } };
    if found == NO_ATTRIBUTES { 0 } else { (found & DIRECTORY) as i32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathIsDirectoryW(path: *const u16) -> i32 {
    let found = if path.is_null() { NO_ATTRIBUTES } else { unsafe { GetFileAttributesW(path) } };
    if found == NO_ATTRIBUTES { 0 } else { (found & DIRECTORY) as i32 }
}
