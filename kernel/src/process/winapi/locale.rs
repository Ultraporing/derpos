//! Comparing and mapping strings and what `GetLocaleInfo` knows. There is one language: the invariant locale of
//! Windows, which answers as English (United States) for the user's and the system's locale.

use super::*;
use core::cmp::Ordering as Order;

const INVARIANT: u64 = 0x7F;
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
/// The longest string that is compared or mapped.
const TEXT_LIMIT: usize = 1 << 16;

/// Windows maps case one unit to one unit.
fn mapped(unit: u16, upper: bool) -> u16 {
    let Some(c) = char::from_u32(unit as u32) else { return unit };
    let one = |mut i: core::char::ToUppercase| if i.len() == 1 { i.next() } else { None };
    let other = match upper {
        true => one(c.to_uppercase()),
        false => c.to_lowercase().next(),
    };
    other.and_then(|o| u16::try_from(o as u32).ok()).unwrap_or(unit)
}

/// As a dictionary orders: the letters first without their case, then the length, then lowercase before uppercase.
fn linguistic(a: &[u16], b: &[u16], ignore_case: bool) -> Order {
    let fold = |s: &[u16]| s.iter().map(|&u| mapped(u, false)).collect::<Vec<u16>>();
    let letters = fold(a).cmp(&fold(b));
    if letters != Order::Equal || ignore_case {
        return letters;
    }
    let differ = a.iter().zip(b).find(|(x, y)| x != y);
    match differ {
        Some((&x, &y)) => (x != mapped(x, false)).cmp(&(y != mapped(y, false))).then(x.cmp(&y)),
        None => Order::Equal,
    }
}

/// `CompareString` results: 1 less, 2 equal, 3 greater.
fn result(order: Order) -> Done {
    Done::Return((order as i64 + 2) as u64)
}

/// The character classes of `CT_CTYPE1`.
fn character_type(unit: u16) -> u16 {
    let Some(c) = char::from_u32(unit as u32) else { return 0 };
    let mut kind = 0x200; // defined
    let mut add = |yes: bool, bit: u16| kind |= if yes { bit } else { 0 };
    add(c.is_uppercase(), 1);
    add(c.is_lowercase(), 2);
    add(c.is_ascii_digit(), 4);
    add(c.is_whitespace(), 8);
    add(c.is_ascii_punctuation(), 0x10);
    add(c.is_control(), 0x20);
    add(c == ' ' || c == '\t', 0x40);
    add(c.is_ascii_hexdigit(), 0x80);
    add(c.is_alphabetic(), 0x100);
    kind
}

/// What `GetLocaleInfo` says about `kind`.
fn information(locale: u64, kind: u32) -> Option<&'static str> {
    let invariant = locale == INVARIANT;
    Some(match kind {
        0x0B => "437",
        0x0C | 0x0F => ",",
        0x0E => ".",
        0x1D => "/",
        0x1E => ":",
        0x1F => "MM/dd/yyyy",
        0x20 => "dddd, dd MMMM yyyy",
        0x28 => "AM",
        0x29 => "PM",
        0x2A..=0x30 => DAYS[(kind - 0x2A) as usize],
        0x31..=0x37 => &DAYS[(kind - 0x31) as usize][..3],
        0x38..=0x43 => MONTHS[(kind - 0x38) as usize],
        0x44..=0x4F => &MONTHS[(kind - 0x44) as usize][..3],
        0x59 => {
            if invariant {
                "iv"
            } else {
                "en"
            }
        }
        0x5A => {
            if invariant {
                "IV"
            } else {
                "US"
            }
        }
        0x5C => {
            if invariant {
                ""
            } else {
                "en-US"
            }
        }
        0x1001 => {
            if invariant {
                "Invariant Language"
            } else {
                "English"
            }
        }
        0x1002 => {
            if invariant {
                "Invariant Country"
            } else {
                "United States"
            }
        }
        0x1003 => "HH:mm:ss",
        0x1004 => "1252",
        _ => return None,
    })
}

impl Process {
    /// A string argument of `count` units, or up to and with its NUL if the count is negative.
    fn units(&mut self, address: u64, count: u64) -> Option<Vec<u16>> {
        let count = count as i32;
        let mut units = Vec::new();
        if count >= 0 {
            if count as usize > TEXT_LIMIT || !self.accessible(address, count as u64 * 2, false) {
                return None;
            }
            for i in 0..count as u64 {
                units.push(unsafe { ((address + i * 2) as *const u16).read_unaligned() });
            }
            return Some(units);
        }
        for i in 0..TEXT_LIMIT as u64 {
            if !self.accessible(address + i * 2, 2, false) {
                return None;
            }
            units.push(unsafe { ((address + i * 2) as *const u16).read_unaligned() });
            if units.last() == Some(&0) {
                return Some(units);
            }
        }
        None
    }

    /// Writes a result of units for a caller that gave room for `capacity` of them (0: asks how much is needed).
    fn give(&mut self, address: u64, capacity: u64, units: &[u16]) -> Done {
        let capacity = capacity as u32 as usize;
        if capacity == 0 {
            return Done::Return(units.len() as u64);
        }
        if units.len() > capacity || !self.accessible(address, units.len() as u64 * 2, true) {
            self.set_error(122);
            return Done::Return(0);
        }
        for (i, u) in units.iter().enumerate() {
            unsafe { (address as *mut u16).add(i).write_unaligned(*u) }
        }
        Done::Return(units.len() as u64)
    }

    fn compare(&mut self, (a, na): (u64, u64), (b, nb): (u64, u64), ignore_case: bool, ordinal: bool) -> Done {
        let (Some(mut x), Some(mut y)) = (self.units(a, na), self.units(b, nb)) else {
            self.set_error(87);
            return Done::Return(0);
        };
        // the NUL counted for a negative length is not part of the text
        for (text, count) in [(&mut x, na), (&mut y, nb)] {
            if (count as i32) < 0 {
                text.pop();
            }
        }
        if ordinal {
            let fold = |u: &u16| if ignore_case { mapped(*u, true) } else { *u };
            return result(x.iter().map(fold).cmp(y.iter().map(fold)));
        }
        result(linguistic(&x, &y, ignore_case))
    }

    /// `LCMapString`: upper or lower case, or a sort key (bytes).
    fn map_string(&mut self, flags: u64, (from, count): (u64, u64), to: u64, capacity: u64) -> Done {
        let Some(units) = self.units(from, count) else {
            self.set_error(87);
            return Done::Return(0);
        };
        if flags & 0x400 != 0 {
            let letters = units.iter().take_while(|&&u| u != 0);
            let mut key: Vec<u8> = letters.clone().flat_map(|&u| mapped(u, false).to_be_bytes()).collect();
            key.push(1);
            if flags & 1 == 0 {
                key.extend(letters.map(|&u| 2 + (u != mapped(u, false)) as u8));
            }
            key.push(0);
            let capacity = capacity as u32 as usize;
            if capacity != 0 && (key.len() > capacity || !self.accessible(to, key.len() as u64, true)) {
                self.set_error(122);
                return Done::Return(0);
            }
            if capacity != 0 {
                unsafe { core::ptr::copy_nonoverlapping(key.as_ptr(), to as *mut u8, key.len()) }
            }
            return Done::Return(key.len() as u64);
        }
        let mapped: Vec<u16> = match flags & 0x300 {
            0x200 => units.iter().map(|&u| mapped(u, true)).collect(),
            0x100 => units.iter().map(|&u| mapped(u, false)).collect(),
            _ => units,
        };
        self.give(to, capacity, &mapped)
    }

    /// `GetLocaleInfo(locale, kind, data, capacity)`.
    fn locale_info(&mut self, locale: u64, kind: u32, data: u64, capacity: u64, wide: bool) -> Done {
        let number = kind & 0x2000_0000 != 0;
        let Some(text) = information(locale & 0xFFFF_FFFF, kind & 0xFFFF) else {
            self.set_error(1004);
            return Done::Return(0);
        };
        if number {
            let value: u32 = text.parse().unwrap_or(0);
            if capacity as u32 != 0 {
                if !self.accessible(data, 4, true) {
                    self.set_error(122);
                    return Done::Return(0);
                }
                self.store_dword(data, value);
            }
            return Done::Return(if wide { 2 } else { 4 });
        }
        if wide {
            let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
            return self.give(data, capacity, &units);
        }
        let needed = text.len() as u64 + 1;
        if capacity as u32 == 0 {
            return Done::Return(needed);
        }
        if (capacity as u32 as u64) < needed || !self.accessible(data, needed, true) {
            self.set_error(122);
            return Done::Return(0);
        }
        unsafe {
            core::ptr::copy_nonoverlapping(text.as_ptr(), data as *mut u8, text.len());
            *(data as *mut u8).add(text.len()) = 0;
        }
        Done::Return(needed)
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    // NORM_IGNORECASE and LINGUISTIC_IGNORECASE
    let ignore_case = a[1] & 0x11 != 0;
    match name {
        // CompareString(locale or name, flags, a, count, b, count)
        "CompareStringW" | "CompareStringEx" => {
            let second = (p.stack_argument(rsp, 0), p.stack_argument(rsp, 1));
            p.compare((a[2], a[3]), second, ignore_case, false)
        }
        // CompareStringOrdinal(a, count, b, count, ignore case)
        "CompareStringOrdinal" => {
            let ignore = p.stack_argument(rsp, 0) as u32 != 0;
            p.compare((a[0], a[1]), (a[2], a[3]), ignore, true)
        }
        // LCMapString(locale or name, flags, from, count, to, capacity)
        "LCMapStringW" | "LCMapStringEx" => {
            let (to, capacity) = (p.stack_argument(rsp, 0), p.stack_argument(rsp, 1));
            p.map_string(a[1], (a[2], a[3]), to, capacity)
        }
        // GetLocaleInfoEx(locale name, type, data, size): every name is the one language there is
        "GetLocaleInfoEx" => p.locale_info(0x409, a[1] as u32, a[2], a[3], true),
        "GetLocaleInfoW" | "GetLocaleInfoA" => p.locale_info(a[0], a[1] as u32, a[2], a[3], name.ends_with('W')),
        // GetStringTypeW(type, text, count, types): only the first type says something here
        "GetStringTypeW" => match p.units(a[1], a[2]) {
            Some(units) if p.accessible(a[3], units.len() as u64 * 2, true) => {
                for (i, &u) in units.iter().enumerate() {
                    let kind = if a[0] == 1 { character_type(u) } else { 0 };
                    unsafe { (a[3] as *mut u16).add(i).write_unaligned(kind) }
                }
                Done::Return(1)
            }
            _ => {
                p.set_error(87);
                Done::Return(0)
            }
        },
        "GetUserDefaultLocaleName" | "GetSystemDefaultLocaleName" => {
            let units: Vec<u16> = "en-US".encode_utf16().chain([0]).collect();
            p.give(a[0], (a[1] as u32 as u64).max(1), &units)
        }
        _ => Done::Next,
    }
}
