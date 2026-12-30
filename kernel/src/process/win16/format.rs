//! `wsprintf` and `wvsprintf`: `%[-][#][0][width][.precision][l]{d i u x X c s %}`. The format and every argument come
//! from the program: the output is at most 1024 bytes with its NUL, as on Windows, and every read is checked.

use super::api::{Call, Far, Function, function};
use crate::usercopy;
use alloc::vec::Vec;

pub(super) const API: &[Function] =
    &[function("USER", 420, "_WSPRINTF", 0, wsprintf), function("USER", 421, "WVSPRINTF", 12, wvsprintf)];

/// The longest result, without the NUL.
const LIMIT: usize = 1023;

#[derive(Default)]
struct Spec {
    left: bool,
    alternate: bool,
    zero: bool,
    width: usize,
    precision: Option<usize>,
    long: bool,
}

/// Where the arguments lie: on the stack (`wsprintf` is `cdecl`: the caller removes them) or in an array.
enum Arguments {
    Stack(u32),
    Array(Far),
}

impl Arguments {
    fn word(&mut self, call: &mut Call) -> Option<u16> {
        match self {
            Arguments::Stack(at) => {
                let word = call.word(*at)?;
                *at += 2;
                Some(word)
            }
            Arguments::Array(at) => {
                let word = u16::from_le_bytes(call.read(*at)?);
                at.offset = at.offset.checked_add(2)?;
                Some(word)
            }
        }
    }

    fn long(&mut self, call: &mut Call) -> Option<u32> {
        let low = self.word(call)? as u32;
        Some(low | (self.word(call)? as u32) << 16)
    }
}

/// Appends `text` padded to the width: `sign` (and the `0x` of `#x`) stays before the zeros.
fn field(out: &mut Vec<u8>, spec: &Spec, prefix: &[u8], text: &[u8]) {
    let fill = spec.width.saturating_sub(prefix.len() + text.len());
    let pad = |out: &mut Vec<u8>, byte: u8| out.extend(core::iter::repeat_n(byte, fill.min(LIMIT)));
    if !spec.left && !spec.zero {
        pad(out, b' ');
    }
    out.extend_from_slice(prefix);
    if !spec.left && spec.zero {
        pad(out, b'0');
    }
    out.extend_from_slice(text);
    if spec.left {
        pad(out, b' ');
    }
}

fn number(out: &mut Vec<u8>, spec: &Spec, conversion: u8, value: u32) {
    let signed = matches!(conversion, b'd' | b'i');
    let value = match (spec.long, signed) {
        (true, true) => value as i32 as i64,
        (true, false) => value as i64,
        (false, true) => value as u16 as i16 as i64,
        (false, false) => value as u16 as i64,
    };
    let digits: &[u8; 16] = if conversion == b'X' { b"0123456789ABCDEF" } else { b"0123456789abcdef" };
    let base = if matches!(conversion, b'x' | b'X') { 16 } else { 10 };
    let mut rest = value.unsigned_abs();
    let mut text = Vec::new();
    loop {
        text.push(digits[(rest % base) as usize]);
        rest /= base;
        if rest == 0 {
            break;
        }
    }
    text.resize(text.len().max(spec.precision.unwrap_or(0).min(LIMIT)), b'0');
    text.reverse();
    let prefix: &[u8] = match conversion {
        _ if value < 0 => b"-",
        b'x' if spec.alternate => b"0x",
        b'X' if spec.alternate => b"0X",
        _ => b"",
    };
    field(out, spec, prefix, &text);
}

/// Reads the flags, width, precision and size at `format[at..]`; answers the conversion's place.
fn spec(format: &[u8], mut at: usize) -> (Spec, usize) {
    let mut spec = Spec::default();
    while let Some(&flag @ (b'-' | b'#' | b'0')) = format.get(at) {
        match flag {
            b'-' => spec.left = true,
            b'#' => spec.alternate = true,
            _ => spec.zero = true,
        }
        at += 1;
    }
    let digits = |at: &mut usize| {
        let mut value = 0usize;
        while let Some(d) = format.get(*at).filter(|d| d.is_ascii_digit()) {
            value = (value * 10 + (d - b'0') as usize).min(LIMIT);
            *at += 1;
        }
        value
    };
    spec.width = digits(&mut at);
    if format.get(at) == Some(&b'.') {
        at += 1;
        spec.precision = Some(digits(&mut at));
    }
    if format.get(at) == Some(&b'l') {
        spec.long = true;
        at += 1;
    }
    (spec, at)
}

/// The string of `%s`: up to its NUL, but no more than `most` bytes are read, so it needs none within them.
fn string(call: &mut Call, from: Far, most: usize) -> Option<Vec<u8>> {
    let mut text = Vec::new();
    if from == Far::default() {
        return Some(text);
    }
    for i in 0..most as u32 {
        let address = call.process.segment_address(from.segment, from.offset as u32 + i, 1, false)?;
        // SAFETY: a byte of the program's readable memory, checked
        match usercopy::read::<u8>(address) {
            0 => break,
            byte => text.push(byte),
        }
    }
    Some(text)
}

/// The formatted text; None if the program gave a pointer that leads nowhere.
fn render(call: &mut Call, format: &[u8], mut arguments: Arguments) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < format.len() && out.len() < LIMIT {
        if format[at] != b'%' {
            out.push(format[at]);
            at += 1;
            continue;
        }
        let (spec, place) = spec(format, at + 1);
        let Some(&conversion) = format.get(place) else { break };
        at = place + 1;
        match conversion {
            b'd' | b'i' | b'u' | b'x' | b'X' => {
                let value = if spec.long { arguments.long(call)? } else { arguments.word(call)? as u32 };
                number(&mut out, &spec, conversion, value);
            }
            b'c' => {
                let c = arguments.word(call)? as u8;
                field(&mut out, &spec, b"", &[c]);
            }
            b's' => {
                let from = Far::from(arguments.long(call)?);
                let text = string(call, from, spec.precision.unwrap_or(LIMIT).min(LIMIT))?;
                field(&mut out, &spec, b"", &text);
            }
            // "%%" and anything unknown stand for themselves
            other => out.push(other),
        }
    }
    out.truncate(LIMIT);
    Some(out)
}

fn finish(call: &mut Call, to: Far, format: Far, arguments: Arguments) -> Option<u32> {
    let format = call.string(format)?;
    let mut text = render(call, &format, arguments)?;
    let length = text.len() as u32;
    text.push(0);
    call.write(to, &text)?;
    Some(length)
}

fn wsprintf(call: &mut Call) -> Option<u32> {
    let (to, format) = (call.far(0)?, call.far(4)?);
    finish(call, to, format, Arguments::Stack(8))
}

fn wvsprintf(call: &mut Call) -> Option<u32> {
    let (array, format, to) = (call.far(0)?, call.far(4)?, call.far(8)?);
    finish(call, to, format, Arguments::Array(array))
}

/// Checks of the number formats, for `selftest`.
pub(super) fn selftest() -> bool {
    let show = |format: &[u8], conversion: u8, value: u32| {
        let (spec, _) = spec(format, 0);
        let mut out = Vec::new();
        number(&mut out, &spec, conversion, value);
        out
    };
    show(b"d", b'd', 0xFFFF) == b"-1"
        && show(b"u", b'u', 0xFFFF) == b"65535"
        && show(b"ld", b'd', 0x8000_0000) == b"-2147483648"
        && show(b"05d", b'd', 0xFFFE) == b"-0002"
        && show(b"-4x", b'x', 0xAB) == b"ab  "
        && show(b"#06X", b'X', 0xAB) == b"0X00AB"
        && show(b".3u", b'u', 7) == b"007"
        && show(b"99999999999d", b'd', 1).len() == LIMIT
}
