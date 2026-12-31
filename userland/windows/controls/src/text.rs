//! A line of output without a standard library.

use super::win::{GetStdHandle, WriteFile};

pub struct Line {
    data: [u8; 160],
    length: usize,
}

impl Line {
    pub fn new(start: &str) -> Line {
        let mut line = Line { data: [0; 160], length: 0 };
        line.add(start.as_bytes());
        line
    }

    fn add(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if self.length < self.data.len() - 1 {
                self.data[self.length] = byte;
                self.length += 1;
            }
        }
    }

    /// A number with its sign, then a space.
    pub fn number(&mut self, value: isize) -> &mut Line {
        let mut digits = [0u8; 24];
        let (mut first, mut rest) = (digits.len() - 1, value.unsigned_abs() as u32);
        digits[first] = b' ';
        loop {
            first -= 1;
            digits[first] = b'0' + (rest % 10) as u8;
            rest /= 10;
            if rest == 0 {
                break;
            }
        }
        if value < 0 {
            first -= 1;
            digits[first] = b'-';
        }
        self.add(&digits[first..]);
        self
    }

    /// An ASCII text in UTF-16 up to its NUL, then a space.
    pub fn wide(&mut self, text: &[u16]) -> &mut Line {
        for &unit in text.iter().take_while(|&&u| u != 0) {
            self.add(&[unit as u8]);
        }
        self.add(b" ");
        self
    }

    /// The line, without the space at its end.
    pub fn say(&mut self) {
        while self.length > 0 && self.data[self.length - 1] == b' ' {
            self.length -= 1;
        }
        self.data[self.length] = b'\n';
        let mut done = 0;
        // SAFETY: standard output, the line and its length
        unsafe {
            let output = GetStdHandle(-11i32 as u32);
            WriteFile(output, self.data.as_ptr(), self.length as u32 + 1, &mut done, core::ptr::null());
        }
    }
}
