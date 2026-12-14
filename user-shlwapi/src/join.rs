//! PathCanonicalize, PathCombine, PathAppend and PathMatchSpec.

use crate::path::{drive_letter, relative, root};
use crate::text::{Buffer, MAX_PATH, Unit, is, text};

/// Resolves the `.` and `..` parts of a path as Windows does.
fn canonical<U: Unit>(p: &[U]) -> Buffer<U> {
    let mut out = Buffer::new();
    let mut i = 0;
    while i < p.len() {
        let starts = i == 0 || is(p[i - 1], b'\\');
        let ends = |at: usize| p.get(at).is_none_or(|&c| is(c, b'\\'));
        let dot = |at: usize| p.get(at).is_some_and(|&c| is(c, b'.'));
        if starts && is(p[i], b'.') && ends(i + 1) {
            // "." vanishes with the backslash behind it, or with the one in front at the end
            i += 2;
            let s = out.as_slice();
            if i > p.len() && !(s.len() == 3 && drive_letter(s)) {
                let n = s.len().saturating_sub(1);
                out.truncate(n);
            }
        } else if starts && is(p[i], b'.') && dot(i + 1) && ends(i + 2) {
            i += 2;
            if out.as_slice().is_empty() {
                i += 1;
                continue;
            }
            // drop the last part and the backslash in front of it; the next backslash is copied again
            let mut s = out.as_slice();
            if is(s[s.len() - 1], b'\\') {
                s = &s[..s.len() - 1];
            }
            let mut n = s.len();
            if !(n == 2 && drive_letter(s)) {
                n = s.iter().rposition(|&c| is(c, b'\\')).unwrap_or(0);
            }
            out.truncate(n);
        } else {
            while i < p.len() {
                out.push(p[i]);
                i += 1;
                if is(p[i - 1], b'\\') {
                    break;
                }
            }
        }
    }
    let s = out.as_slice();
    if s.is_empty() || (s.len() == 2 && drive_letter(s)) {
        out.push(U::of(b'\\' as u32));
    }
    out
}

/// `dir` and `file` as one path; None if there is none.
fn combine<U: Unit>(dir: &[U], file: &[U]) -> Option<Buffer<U>> {
    let mut joined = Buffer::new();
    if file.is_empty() {
        joined.extend(dir);
    } else if dir.is_empty() {
        joined.extend(file);
    } else if !relative(file) {
        if is(file[0], b'\\') && !(file.len() > 1 && is(file[1], b'\\')) {
            // rooted on the drive or share of `dir`
            let n = root(dir);
            if n == 0 {
                return None;
            }
            joined.extend(&dir[..n]);
            let rooted = joined.as_slice().last().is_some_and(|&c| is(c, b'\\'));
            joined.extend(&file[rooted as usize..]);
        } else {
            joined.extend(file);
        }
    } else {
        joined.extend(dir);
        if !is(dir[dir.len() - 1], b'\\') {
            joined.push(U::of(b'\\' as u32));
        }
        joined.extend(file);
    }
    let out = canonical(joined.as_slice());
    (!joined.overflow && !out.overflow).then_some(out)
}

unsafe fn canonicalize<U: Unit>(out: *mut U, path: *const U) -> i32 {
    if out.is_null() || path.is_null() {
        return 0;
    }
    let p = unsafe { text(path) };
    let result = canonical(p);
    if result.overflow || p.len() >= MAX_PATH {
        unsafe { *out = U::of(0) };
        return 0;
    }
    unsafe { result.store(out) };
    1
}

unsafe fn path_combine<U: Unit>(out: *mut U, dir: *const U, file: *const U) -> *mut U {
    if out.is_null() || (dir.is_null() && file.is_null()) {
        return core::ptr::null_mut();
    }
    // `out` may be one of the inputs: the result is built aside first
    match combine(unsafe { text(dir) }, unsafe { text(file) }) {
        Some(result) => {
            unsafe { result.store(out) };
            out
        }
        None => {
            unsafe { *out = U::of(0) };
            core::ptr::null_mut()
        }
    }
}

unsafe fn append<U: Unit>(path: *mut U, more: *const U) -> i32 {
    if path.is_null() || more.is_null() {
        return 0;
    }
    let mut more_text = unsafe { text(more) };
    if !(more_text.len() > 1 && is(more_text[0], b'\\') && is(more_text[1], b'\\')) {
        while more_text.first().is_some_and(|&c| is(c, b'\\')) {
            more_text = &more_text[1..];
        }
    }
    match combine(unsafe { text(path) }, more_text) {
        Some(result) => {
            unsafe { result.store(path) };
            1
        }
        None => {
            unsafe { *path = U::of(0) };
            0
        }
    }
}

/// `*` stands for any units, `?` for one; case does not count.
fn wildcard<U: Unit>(name: &[U], pattern: &[U]) -> bool {
    let (mut n, mut p) = (0, 0);
    let mut star = None;
    while n < name.len() {
        if p < pattern.len() && is(pattern[p], b'*') {
            star = Some((p, n));
            p += 1;
        } else if p < pattern.len() && (is(pattern[p], b'?') || pattern[p].lower() == name[n].lower()) {
            (n, p) = (n + 1, p + 1);
        } else if let Some((at, from)) = star {
            star = Some((at, from + 1));
            (n, p) = (from + 1, at + 1);
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| is(c, b'*'))
}

/// One of the patterns separated by `;` matches.
fn matches<U: Unit>(name: &[U], patterns: &[U]) -> bool {
    patterns.is_empty()
        || patterns.split(|&c| is(c, b';')).any(|mut pattern| {
            while pattern.first().is_some_and(|&c| is(c, b' ')) {
                pattern = &pattern[1..];
            }
            let all = pattern.len() == 3 && is(pattern[0], b'*') && is(pattern[1], b'.') && is(pattern[2], b'*');
            all || wildcard(name, pattern)
        })
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathCanonicalizeA(out: *mut u8, path: *const u8) -> i32 {
    unsafe { canonicalize(out, path) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathCanonicalizeW(out: *mut u16, path: *const u16) -> i32 {
    unsafe { canonicalize(out, path) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathCombineA(out: *mut u8, dir: *const u8, file: *const u8) -> *mut u8 {
    unsafe { path_combine(out, dir, file) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathCombineW(out: *mut u16, dir: *const u16, file: *const u16) -> *mut u16 {
    unsafe { path_combine(out, dir, file) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathAppendA(path: *mut u8, more: *const u8) -> i32 {
    unsafe { append(path, more) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathAppendW(path: *mut u16, more: *const u16) -> i32 {
    unsafe { append(path, more) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathMatchSpecA(name: *const u8, patterns: *const u8) -> i32 {
    unsafe { matches(text(name), text(patterns)) as i32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathMatchSpecW(name: *const u16, patterns: *const u16) -> i32 {
    unsafe { matches(text(name), text(patterns)) as i32 }
}
