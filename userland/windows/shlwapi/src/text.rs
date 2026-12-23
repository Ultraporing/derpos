//! Zero terminated strings of bytes (the A functions) and of UTF-16 units (the W functions).

/// The most units a path buffer of a program holds, with the terminator (MAX_PATH).
pub const MAX_PATH: usize = 260;

pub trait Unit: Copy + PartialEq + 'static {
    fn code(self) -> u32;
    fn of(code: u32) -> Self;
    /// The unit in lower case: ASCII for bytes, the basic plane for UTF-16.
    fn lower(self) -> u32;
}

impl Unit for u8 {
    fn code(self) -> u32 {
        self as u32
    }
    fn of(code: u32) -> u8 {
        code as u8
    }
    fn lower(self) -> u32 {
        self.to_ascii_lowercase() as u32
    }
}

impl Unit for u16 {
    fn code(self) -> u32 {
        self as u32
    }
    fn of(code: u32) -> u16 {
        code as u16
    }
    fn lower(self) -> u32 {
        match char::from_u32(self as u32) {
            Some(c) => c.to_lowercase().next().map_or(self as u32, |l| l as u32),
            None => self as u32,
        }
    }
}

/// Is the unit this ASCII character?
pub fn is<U: Unit>(unit: U, c: u8) -> bool {
    unit.code() == c as u32
}

/// The string at `pointer` without its terminator; empty for null.
///
/// # Safety
/// `pointer` is null or points to a zero terminated string that stays as it is while the slice is used.
pub unsafe fn text<'a, U: Unit>(pointer: *const U) -> &'a [U] {
    if pointer.is_null() {
        return &[];
    }
    let mut length = 0;
    unsafe {
        while (*pointer.add(length)).code() != 0 {
            length += 1;
        }
        core::slice::from_raw_parts(pointer, length)
    }
}

/// A string being built, never longer than a path buffer takes.
pub struct Buffer<U: Unit> {
    units: [U; MAX_PATH],
    length: usize,
    pub overflow: bool,
}

impl<U: Unit> Buffer<U> {
    pub fn new() -> Self {
        Buffer { units: [U::of(0); MAX_PATH], length: 0, overflow: false }
    }

    pub fn push(&mut self, unit: U) {
        if self.length + 1 < MAX_PATH {
            self.units[self.length] = unit;
            self.length += 1;
        } else {
            self.overflow = true;
        }
    }

    pub fn extend(&mut self, units: &[U]) {
        for &unit in units {
            self.push(unit);
        }
    }

    pub fn truncate(&mut self, length: usize) {
        self.length = self.length.min(length);
    }

    pub fn as_slice(&self) -> &[U] {
        &self.units[..self.length]
    }

    /// Writes the string and its terminator.
    ///
    /// # Safety
    /// `out` has room for `MAX_PATH` units.
    pub unsafe fn store(&self, out: *mut U) {
        for (at, &unit) in self.as_slice().iter().chain(core::iter::once(&U::of(0))).enumerate() {
            unsafe { *out.add(at) = unit };
        }
    }
}
