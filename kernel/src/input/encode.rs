//! The terminal view of keys: what a program that reads raw bytes gets for a key (the bytes of an
//! xterm), and the other way round for a terminal on the serial port.

use crate::text;

/// Cursor and function keys with their xterm sequence: the number of `ESC [ <n> ~`, or the letter
/// of `ESC [ <letter>` / `ESC O <letter>`.
const KEYS: &[(char, &[u8])] = &[
    (text::UP, b"\x1b[A"),
    (text::DOWN, b"\x1b[B"),
    (text::RIGHT, b"\x1b[C"),
    (text::LEFT, b"\x1b[D"),
    (text::HOME, b"\x1b[H"),
    (text::END, b"\x1b[F"),
    (text::INSERT, b"\x1b[2~"),
    (text::DELETE, b"\x1b[3~"),
    (text::PAGE_UP, b"\x1b[5~"),
    (text::PAGE_DOWN, b"\x1b[6~"),
];
/// F1 to F12.
const FUNCTION: [&[u8]; 12] = [
    b"\x1bOP",
    b"\x1bOQ",
    b"\x1bOR",
    b"\x1bOS",
    b"\x1b[15~",
    b"\x1b[17~",
    b"\x1b[18~",
    b"\x1b[19~",
    b"\x1b[20~",
    b"\x1b[21~",
    b"\x1b[23~",
    b"\x1b[24~",
];

/// The bytes a raw program reads for a key: UTF-8 for characters, ESC (0x1B) for Esc, 0x7F for Backspace,
/// CR for Enter, escape sequences for cursor and function keys.
pub fn bytes(c: char) -> alloc::vec::Vec<u8> {
    if let Some((_, sequence)) = KEYS.iter().find(|(key, _)| *key == c) {
        return sequence.to_vec();
    }
    if let Some(n) = text::function_number(c) {
        return FUNCTION[n - 1].to_vec();
    }
    match c {
        '\n' | '\r' => alloc::vec![b'\r'],
        '\x08' => alloc::vec![0x7F],
        c if ('\u{E000}'..='\u{F8FF}').contains(&c) => alloc::vec::Vec::new(), // a key without a sequence
        c => c.encode_utf8(&mut [0; 4]).as_bytes().to_vec(),
    }
}

/// The key of `ESC [ <number> <last>` ("~" for the numbered ones, else a letter) on a serial terminal.
pub fn from_csi(number: u32, last: u8) -> Option<char> {
    match (number, last) {
        (_, b'A') => Some(text::UP),
        (_, b'B') => Some(text::DOWN),
        (_, b'C') => Some(text::RIGHT),
        (_, b'D') => Some(text::LEFT),
        (_, b'H') => Some(text::HOME),
        (_, b'F') => Some(text::END),
        (1 | 7, b'~') => Some(text::HOME),
        (2, b'~') => Some(text::INSERT),
        (3, b'~') => Some(text::DELETE),
        (4 | 8, b'~') => Some(text::END),
        (5, b'~') => Some(text::PAGE_UP),
        (6, b'~') => Some(text::PAGE_DOWN),
        (n, b'~') => FUNCTION.iter().position(|s| s.starts_with(b"\x1b[") && number_of(s) == n).map(function_key),
        _ => None,
    }
}

/// F1 to F4 as `ESC O <P to S>` on a serial terminal.
pub fn from_ss3(last: u8) -> Option<char> {
    (b'P'..=b'S').contains(&last).then(|| function_key((last - b'P') as usize))
}

fn function_key(index: usize) -> char {
    text::function(index + 1)
}

/// The number in `ESC [ <number> ~`.
fn number_of(sequence: &[u8]) -> u32 {
    sequence.iter().filter(|b| b.is_ascii_digit()).fold(0, |n, b| n * 10 + (b - b'0') as u32)
}
