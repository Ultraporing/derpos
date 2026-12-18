//! The `Str*` functions, and the two registry and window functions programs commonly import.

use crate::text::{Unit, is, text};
use core::cmp::Ordering;

fn equal<U: Unit>(a: U, b: U, ignore: bool) -> bool {
    if ignore { a.lower() == b.lower() } else { a == b }
}

fn find<U: Unit>(hay: &[U], needle: &[U], ignore: bool) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w.iter().zip(needle).all(|(&a, &b)| equal(a, b, ignore)))
}

fn rfind<U: Unit>(hay: &[U], needle: &[U]) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    hay.windows(needle.len()).rposition(|w| w.iter().zip(needle).all(|(&a, &b)| equal(a, b, true)))
}

/// How many units at the start are (`inside`) or are not in `set`.
fn span<U: Unit>(p: &[U], set: &[U], inside: bool, ignore: bool) -> i32 {
    p.iter().take_while(|&&c| set.iter().any(|&s| equal(s, c, ignore)) == inside).count() as i32
}

/// By code, or with `ignore` by lower case code.
fn ordinal<U: Unit>(a: &[U], b: &[U], ignore: bool) -> Ordering {
    let key = |c: &U| if ignore { c.lower() } else { c.code() };
    a.iter().map(key).cmp(b.iter().map(key))
}

/// As Windows sorts for people, simplified: of two strings that differ only in case the lower case one is first.
fn linguistic<U: Unit>(a: &[U], b: &[U]) -> Ordering {
    ordinal(a, b, true).then_with(|| {
        let upper = |c: &U| c.lower() != c.code();
        a.iter().map(upper).cmp(b.iter().map(upper))
    })
}

/// Runs of digits count as numbers (the order of Explorer).
fn logical<U: Unit>(mut a: &[U], mut b: &[U]) -> Ordering {
    let digit = |c: &U| u8::try_from(c.code()).is_ok_and(|c| c.is_ascii_digit());
    loop {
        match (a.first(), b.first()) {
            (Some(x), Some(y)) if digit(x) && digit(y) => {
                let (n, m) = (a.iter().take_while(|c| digit(c)).count(), b.iter().take_while(|c| digit(c)).count());
                let significant = |d: &[U]| d.iter().position(|&c| !is(c, b'0')).unwrap_or(d.len());
                let (s, t) = (&a[significant(&a[..n])..n], &b[significant(&b[..m])..m]);
                let order = s.len().cmp(&t.len()).then_with(|| ordinal(s, t, false));
                if order != Ordering::Equal {
                    return order;
                }
                (a, b) = (&a[n..], &b[m..]);
            }
            (Some(x), Some(y)) if x.lower() == y.lower() => (a, b) = (&a[1..], &b[1..]),
            (Some(x), Some(y)) => return x.lower().cmp(&y.lower()),
            (x, y) => return x.is_some().cmp(&y.is_some()),
        }
    }
}

fn first<U: Unit>(p: &[U], limit: i32) -> &[U] {
    &p[..p.len().min(limit.max(0) as usize)]
}

/// Copies `from` to `to`, at most `room - 1` units and a terminator.
unsafe fn copy<U: Unit>(to: *mut U, from: &[U], room: usize) {
    if room == 0 || to.is_null() {
        return;
    }
    let n = from.len().min(room - 1);
    unsafe {
        core::ptr::copy(from.as_ptr(), to, n);
        *to.add(n) = U::of(0);
    }
}

unsafe fn trim<U: Unit>(path: *mut U, chars: *const U) -> i32 {
    if path.is_null() {
        return 0;
    }
    let (p, set) = unsafe { (text(path), text(chars)) };
    let inside = |c: &U| set.contains(c);
    let start = p.iter().position(|c| !inside(c)).unwrap_or(p.len());
    let end = p.iter().rposition(|c| !inside(c)).map_or(start, |at| at + 1);
    let changed = start > 0 || end < p.len();
    unsafe {
        core::ptr::copy(path.add(start), path, end - start);
        *path.add(end - start) = U::of(0);
    }
    changed as i32
}

/// Digits of `base` at the start of `p`, wrapping like Windows does; None without one.
fn digits<U: Unit>(p: &[U], base: u32) -> Option<u64> {
    let mut value = None;
    for c in p {
        let Some(d) = char::from_u32(c.code()).and_then(|c| c.to_digit(base)) else { break };
        value = Some(value.unwrap_or(0u64).wrapping_mul(base as u64).wrapping_add(d as u64));
    }
    value
}

/// StrToIntEx: blanks, a sign and, with flag 1, `0x` may come first.
fn number<U: Unit>(mut p: &[U], flags: u32) -> Option<i64> {
    while p.first().is_some_and(|&c| is(c, b' ') || is(c, b'\t') || is(c, b'\n')) {
        p = &p[1..];
    }
    let negative = p.first().is_some_and(|&c| is(c, b'-'));
    if negative || p.first().is_some_and(|&c| is(c, b'+')) {
        p = &p[1..];
    }
    let hex = flags & 1 != 0 && p.len() > 1 && is(p[0], b'0') && p[1].lower() == b'x' as u32;
    let value = if hex { digits(&p[2..], 16) } else { digits(p, 10) }? as i64;
    Some(if negative { value.wrapping_neg() } else { value })
}

/// StrToInt takes a minus sign only, and nothing in front of it.
fn plain_number<U: Unit>(p: &[U]) -> i32 {
    let negative = p.first().is_some_and(|&c| is(c, b'-'));
    let value = digits(&p[negative as usize..], 10).unwrap_or(0) as i32;
    if negative { value.wrapping_neg() } else { value }
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetProcessHeap() -> usize;
    fn HeapAlloc(heap: usize, flags: u32, size: usize) -> *mut u8;
}

unsafe fn duplicate<U: Unit>(from: *const U) -> *mut U {
    let p = unsafe { text(from) };
    let to = unsafe { HeapAlloc(GetProcessHeap(), 0, (p.len() + 1) * size_of::<U>()) } as *mut U;
    unsafe { copy(to, p, p.len() + 1) };
    to
}

unsafe fn place<U: Unit>(p: *const U, found: Option<usize>) -> *const U {
    found.map_or(core::ptr::null(), |at| unsafe { p.add(at) })
}

/// The string from `p` up to `end`, or all of it.
unsafe fn before<'a, U: Unit>(p: *const U, end: *const U) -> &'a [U] {
    let all = unsafe { text(p) };
    if end.is_null() {
        return all;
    }
    &all[..all.len().min((end as usize).saturating_sub(p as usize) / size_of::<U>())]
}

/// Exports one function: `export!(name (argument: type) -> result, body)`.
macro_rules! export {
    ($name:ident ($($argument:ident: $type:ty),*) -> $result:ty, $body:expr) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "system" fn $name($($argument: $type),*) -> $result {
            #[allow(unused_unsafe)]
            unsafe { $body }
        }
    };
}

/// Exports the functions of one width. A character argument is a 16 bit value for both.
macro_rules! width {
    ($u:ty, $chr:ident $chri:ident $rchr:ident $rchri:ident $str:ident $stri:ident $rstri:ident $pbrk:ident
     $spn:ident $cspn:ident $cspni:ident $cmp:ident $cmpi:ident $cmpc:ident $cmpic:ident $cmpn:ident $cmpni:ident
     $cmpnc:ident $cmpnic:ident $cpyn:ident $ncat:ident $catbuff:ident $dup:ident $trimf:ident $toint:ident
     $tointex:ident $toint64:ident) => {
        export!($chr(p: *const $u, c: u16) -> *const $u, place(p, text(p).iter().position(|&u| u == c as $u)));
        export!(
            $chri(p: *const $u, c: u16) -> *const $u,
            place(p, text(p).iter().position(|&u| equal(u, c as $u, true)))
        );
        export!(
            $rchr(p: *const $u, end: *const $u, c: u16) -> *const $u,
            place(p, before(p, end).iter().rposition(|&u| u == c as $u))
        );
        export!(
            $rchri(p: *const $u, end: *const $u, c: u16) -> *const $u,
            place(p, before(p, end).iter().rposition(|&u| equal(u, c as $u, true)))
        );
        export!($str(p: *const $u, n: *const $u) -> *const $u, place(p, find(text(p), text(n), false)));
        export!($stri(p: *const $u, n: *const $u) -> *const $u, place(p, find(text(p), text(n), true)));
        export!(
            $rstri(p: *const $u, end: *const $u, n: *const $u) -> *const $u,
            place(p, rfind(before(p, end), text(n)))
        );
        export!(
            $pbrk(p: *const $u, set: *const $u) -> *const $u,
            place(p, text(p).iter().position(|c| text(set).contains(c)))
        );
        export!($spn(p: *const $u, set: *const $u) -> i32, span(text(p), text(set), true, false));
        export!($cspn(p: *const $u, set: *const $u) -> i32, span(text(p), text(set), false, false));
        export!($cspni(p: *const $u, set: *const $u) -> i32, span(text(p), text(set), false, true));
        export!($cmp(a: *const $u, b: *const $u) -> i32, linguistic(text(a), text(b)) as i32);
        export!($cmpi(a: *const $u, b: *const $u) -> i32, ordinal(text(a), text(b), true) as i32);
        export!($cmpc(a: *const $u, b: *const $u) -> i32, ordinal(text(a), text(b), false) as i32);
        export!($cmpic(a: *const $u, b: *const $u) -> i32, ordinal(text(a), text(b), true) as i32);
        export!(
            $cmpn(a: *const $u, b: *const $u, n: i32) -> i32,
            linguistic(first(text(a), n), first(text(b), n)) as i32
        );
        export!(
            $cmpni(a: *const $u, b: *const $u, n: i32) -> i32,
            ordinal(first(text(a), n), first(text(b), n), true) as i32
        );
        export!(
            $cmpnc(a: *const $u, b: *const $u, n: i32) -> i32,
            ordinal(first(text(a), n), first(text(b), n), false) as i32
        );
        export!(
            $cmpnic(a: *const $u, b: *const $u, n: i32) -> i32,
            ordinal(first(text(a), n), first(text(b), n), true) as i32
        );
        export!($cpyn(to: *mut $u, from: *const $u, room: i32) -> *mut $u, {
            copy(to, text(from), room.max(0) as usize);
            to
        });
        export!($ncat(to: *mut $u, from: *const $u, limit: i32) -> *mut $u, {
            let length = text(to).len();
            if !to.is_null() && limit > 0 {
                copy(to.add(length), text(from), limit as usize);
            }
            to
        });
        export!($catbuff(to: *mut $u, from: *const $u, size: i32) -> *mut $u, {
            let length = text(to).len();
            if !to.is_null() {
                copy(to.add(length), text(from), (size.max(0) as usize).saturating_sub(length));
            }
            to
        });
        export!($dup(p: *const $u) -> *mut $u, duplicate(p));
        export!($trimf(p: *mut $u, chars: *const $u) -> i32, trim(p, chars));
        export!($toint(p: *const $u) -> i32, plain_number(text(p)));
        export!($tointex(p: *const $u, flags: u32, out: *mut i32) -> i32, {
            let value = number(text(p), flags);
            if !out.is_null() {
                *out = value.unwrap_or(0) as i32;
            }
            value.is_some() as i32
        });
        export!($toint64(p: *const $u, flags: u32, out: *mut i64) -> i32, {
            let value = number(text(p), flags);
            if !out.is_null() {
                *out = value.unwrap_or(0);
            }
            value.is_some() as i32
        });
    };
}

width!(u8, StrChrA StrChrIA StrRChrA StrRChrIA StrStrA StrStrIA StrRStrIA StrPBrkA StrSpnA StrCSpnA StrCSpnIA
    StrCmpA StrCmpIA StrCmpCA StrCmpICA StrCmpNA StrCmpNIA StrCmpNCA StrCmpNICA StrCpyNA StrNCatA StrCatBuffA
    StrDupA StrTrimA StrToIntA StrToIntExA StrToInt64ExA);
width!(u16, StrChrW StrChrIW StrRChrW StrRChrIW StrStrW StrStrIW StrRStrIW StrPBrkW StrSpnW StrCSpnW StrCSpnIW
    StrCmpW StrCmpIW StrCmpCW StrCmpICW StrCmpNW StrCmpNIW StrCmpNCW StrCmpNICW StrCpyNW StrNCatW StrCatBuffW
    StrDupW StrTrimW StrToIntW StrToIntExW StrToInt64ExW);

export!(StrCmpLogicalW(a: *const u16, b: *const u16) -> i32, logical(text(a), text(b)) as i32);

export!(StrCpyW(to: *mut u16, from: *const u16) -> *mut u16, {
    let p = text(from);
    copy(to, p, p.len() + 1);
    to
});

export!(StrCatW(to: *mut u16, from: *const u16) -> *mut u16, {
    let length = text(to).len();
    if !to.is_null() {
        StrCpyW(to.add(length), from);
    }
    to
});

/// The registry of the installed Windows is only read.
#[unsafe(no_mangle)]
pub extern "system" fn SHDeleteKeyW(_key: usize, _sub_key: *const u16) -> u32 {
    5 // ERROR_ACCESS_DENIED
}

/// Edit boxes get no completion list; the call succeeds.
#[unsafe(no_mangle)]
pub extern "system" fn SHAutoComplete(_window: usize, _flags: u32) -> u32 {
    0
}
