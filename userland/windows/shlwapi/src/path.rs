//! The parts of a path: its root, file name, extension and arguments, and the questions about a path.

use crate::text::{Unit, is, text};

pub fn drive_letter<U: Unit>(p: &[U]) -> bool {
    p.len() >= 2 && is(p[1], b':') && u8::try_from(p[0].code()).is_ok_and(|c| c.is_ascii_alphabetic())
}

fn unc<U: Unit>(p: &[U]) -> bool {
    p.len() >= 2 && is(p[0], b'\\') && is(p[1], b'\\')
}

/// The next backslash from `from` on, or the end.
fn separator<U: Unit>(p: &[U], from: usize) -> usize {
    (from..p.len()).find(|&i| is(p[i], b'\\')).unwrap_or(p.len())
}

/// The length of `\\server\share` at the start, or of what there is of it.
fn share_end<U: Unit>(p: &[U]) -> usize {
    let server = separator(p, 2);
    if server == p.len() { server } else { separator(p, server + 1) }
}

/// The length of the root as PathStripToRoot keeps it; 0 without one.
pub fn root<U: Unit>(p: &[U]) -> usize {
    if unc(p) {
        share_end(p)
    } else if p.first().is_some_and(|&c| is(c, b'\\')) {
        1
    } else if drive_letter(p) {
        if p.len() > 2 && is(p[2], b'\\') { 3 } else { 2 }
    } else {
        0
    }
}

/// Where the part behind the root starts (PathSkipRoot).
fn skip_root<U: Unit>(p: &[U]) -> Option<usize> {
    if unc(p) {
        Some((share_end(p) + 1).min(p.len()))
    } else if p.first().is_some_and(|&c| is(c, b'\\')) {
        Some(1)
    } else {
        (drive_letter(p) && p.len() > 2 && is(p[2], b'\\')).then_some(3)
    }
}

/// Where the file name starts: behind the last separator that something follows.
pub fn file_name<U: Unit>(p: &[U]) -> usize {
    let separates = |c: U| is(c, b'\\') || is(c, b'/');
    (1..p.len()).rev().find(|&i| (separates(p[i - 1]) || is(p[i - 1], b':')) && !separates(p[i])).unwrap_or(0)
}

/// Where the extension starts, at its dot; the end without one.
pub fn extension<U: Unit>(p: &[U]) -> usize {
    let mut found = p.len();
    for (i, &c) in p.iter().enumerate() {
        if is(c, b'.') {
            found = i;
        } else if is(c, b'\\') || is(c, b' ') {
            found = p.len();
        }
    }
    found
}

/// Where the arguments of a command line start: behind the first spaces outside quotes.
pub fn arguments<U: Unit>(p: &[U]) -> usize {
    let mut quoted = false;
    for (i, &c) in p.iter().enumerate() {
        if is(c, b'"') {
            quoted = !quoted;
        } else if is(c, b' ') && !quoted {
            return (i + 1..p.len()).find(|&at| !is(p[at], b' ')).unwrap_or(p.len());
        }
    }
    p.len()
}

fn next_component<U: Unit>(p: &[U]) -> Option<usize> {
    if p.is_empty() {
        return None;
    }
    let at = separator(p, 0);
    if at == p.len() {
        return Some(at);
    }
    let double = p.get(at + 1).is_some_and(|&c| is(c, b'\\'));
    Some(at + 1 + double as usize)
}

pub fn relative<U: Unit>(p: &[U]) -> bool {
    !(p.first().is_some_and(|&c| is(c, b'\\')) || drive_letter(p))
}

fn is_root<U: Unit>(p: &[U]) -> bool {
    if unc(p) {
        let separators = p[2..].iter().filter(|&&c| is(c, b'\\')).count();
        separators <= 1 && !(p.len() > 2 && is(p[p.len() - 1], b'\\'))
    } else {
        (p.len() == 1 && is(p[0], b'\\')) || (p.len() == 3 && drive_letter(p) && is(p[2], b'\\'))
    }
}

fn file_spec<U: Unit>(p: &[U]) -> bool {
    !p.iter().any(|&c| is(c, b'\\') || is(c, b':'))
}

fn url<U: Unit>(p: &[U]) -> bool {
    let in_scheme = |c: &&U| u8::try_from(c.code()).is_ok_and(|c| c.is_ascii_alphanumeric() || b"+-.".contains(&c));
    let length = p.iter().take_while(in_scheme).count();
    length >= 2 && p.get(length).is_some_and(|&c| is(c, b':'))
}

fn drive_number<U: Unit>(p: &[U]) -> i32 {
    if drive_letter(p) { (p[0].lower() - b'a' as u32) as i32 } else { -1 }
}

fn same_root<U: Unit>(a: &[U], b: &[U]) -> bool {
    let n = root(a);
    n > 0 && n == root(b) && a[..n].iter().zip(&b[..n]).all(|(x, y)| x.lower() == y.lower())
}

/// Exports a question about one path as `...A` and `...W`.
macro_rules! question {
    ($a:ident $w:ident, $answer:expr) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "system" fn $a(path: *const u8) -> i32 {
            $answer(unsafe { text(path) }) as i32
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "system" fn $w(path: *const u16) -> i32 {
            $answer(unsafe { text(path) }) as i32
        }
    };
}

question!(PathIsRelativeA PathIsRelativeW, relative);
question!(PathIsRootA PathIsRootW, is_root);
question!(PathIsUNCA PathIsUNCW, unc);
question!(PathIsNetworkPathA PathIsNetworkPathW, unc);
question!(PathIsFileSpecA PathIsFileSpecW, file_spec);
question!(PathIsURLA PathIsURLW, url);
question!(PathGetDriveNumberA PathGetDriveNumberW, drive_number);

/// Exports a function that returns a place in the path (or null) as `...A` and `...W`.
macro_rules! place {
    ($a:ident $w:ident, $find:expr) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "system" fn $a(path: *const u8) -> *const u8 {
            match $find(unsafe { text(path) }) {
                Some(at) if !path.is_null() => unsafe { path.add(at) },
                _ => core::ptr::null(),
            }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "system" fn $w(path: *const u16) -> *const u16 {
            match $find(unsafe { text(path) }) {
                Some(at) if !path.is_null() => unsafe { path.add(at) },
                _ => core::ptr::null(),
            }
        }
    };
}

place!(PathFindFileNameA PathFindFileNameW, |p| Some(file_name(p)));
place!(PathFindExtensionA PathFindExtensionW, |p| Some(extension(p)));
place!(PathSkipRootA PathSkipRootW, skip_root);
place!(PathGetArgsA PathGetArgsW, |p| Some(arguments(p)));
place!(PathFindNextComponentA PathFindNextComponentW, next_component);

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathIsSameRootA(a: *const u8, b: *const u8) -> i32 {
    unsafe { same_root(text(a), text(b)) as i32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathIsSameRootW(a: *const u16, b: *const u16) -> i32 {
    unsafe { same_root(text(a), text(b)) as i32 }
}
