//! Unwinding from inside an epilog. The unwind codes only describe the prolog, but the x64 calling convention allows
//! few forms of an epilog, so that the rest of it can be read from the code: the stack is released with
//! `add rsp, n` or `lea rsp, [frame register + n]`, registers are popped, and `ret` or a jump out of the function
//! ends it.

use super::context::Context;
use super::image::{Function, Image};
use super::unwind::{primary, stack};

const RSP: u8 = 4;
/// `add rsp` and one pop for each of the 16 registers: a longer run is no epilog.
const POP_LIMIT: usize = 16;

/// How the epilog releases the stack: rsp is `register + distance`.
type Release = Option<(u8, i64)>;

/// The release of the stack at `at`, if there is one, and the length of the instruction.
fn release(image: &Image, at: u64, frame_register: u8) -> Option<(Release, u64)> {
    let near = |rva: u64| image.byte(rva).map(|b| i64::from(b as i8));
    let far = |rva: u64| image.dword(rva).map(|d| i64::from(d as i32));
    let [rex, code, form] = [image.byte(at)?, image.byte(at + 1)?, image.byte(at + 2)?];
    Some(match (rex, code, form) {
        (0x48, 0x83, 0xC4) if frame_register == 0 => (Some((RSP, near(at + 3)?)), 4),
        (0x48, 0x81, 0xC4) if frame_register == 0 => (Some((RSP, far(at + 3)?)), 7),
        // lea rsp, [register + distance]: the register in the low bits of the form, bit 3 of it in REX.B
        (0x48 | 0x49, 0x8D, _) if frame_register != 0 && form & 0x38 == 0x20 => {
            let register = form & 7 | (rex & 1) << 3;
            // r12 as the base needs one more byte (SIB)
            let skip = u64::from(form & 7 == 4);
            if register != frame_register || skip == 1 && image.byte(at + 3)? != 0x24 {
                return Some((None, 0));
            }
            match form >> 6 {
                0 if form & 7 != 5 => (Some((register, 0)), 3 + skip),
                1 => (Some((register, near(at + 3 + skip)?)), 4 + skip),
                2 => (Some((register, far(at + 3 + skip)?)), 7 + skip),
                _ => (None, 0),
            }
        }
        _ => (None, 0),
    })
}

/// Does the instruction at `at` end an epilog of `function`: a return, or a jump to another function?
fn leaves(image: &Image, at: u64, function: &Function) -> Option<bool> {
    let (first, second) = (image.byte(at)?, image.byte(at + 1)?);
    let target = match (first, second) {
        (0xC2 | 0xC3, _) | (0xF3, 0xC3) => return Some(true),
        // jmp through memory or a register
        (0xFF, form) => return Some(form == 0x25 || form & 0xF8 == 0xE0),
        (0x48 | 0x49, 0xFF) => return Some(image.byte(at + 2)? & 0x38 == 0x20),
        (0xEB, distance) => at.wrapping_add(2).wrapping_add_signed(i64::from(distance as i8)),
        (0xE9, _) => at.wrapping_add(5).wrapping_add_signed(i64::from(image.dword(at + 1)? as i32)),
        _ => return Some(false),
    };
    let own = primary(image, *function)?.begin;
    // a function that jumps to its own start calls itself; other parts of the function are no way out
    let to = image.function_at(image.base.wrapping_add(target)).and_then(|entry| primary(image, entry));
    Some(target == u64::from(own) || to.is_none_or(|entry| entry.begin != own))
}

/// If `pc` is in an epilog of `function`, does the rest of it to `context` (which then has the caller's registers).
pub fn finish(image: &Image, pc: u64, function: &Function, frame_register: u8, context: &mut Context) -> Option<()> {
    let start = pc.checked_sub(image.base)?;
    let (release, length) = release(image, start, frame_register)?;
    let mut at = start + length;
    let mut popped = [0u8; POP_LIMIT];
    let mut count = 0;
    loop {
        let first = image.byte(at)?;
        let (rex, code) = if first & 0xF0 == 0x40 { (first, image.byte(at + 1)?) } else { (0, first) };
        if code & 0xF8 != 0x58 {
            break;
        }
        *popped.get_mut(count)? = code & 7 | (rex & 1) << 3;
        count += 1;
        at += 1 + u64::from(rex != 0);
    }
    if !leaves(image, at, function)? {
        return None;
    }
    let mut rsp = match release {
        Some((RSP, distance)) => context.rsp().wrapping_add_signed(distance),
        Some((register, distance)) => context.register(register).wrapping_add_signed(distance),
        None => context.rsp(),
    };
    for register in popped.iter().take(count) {
        context.set_register(*register, stack(rsp));
        rsp = rsp.wrapping_add(8);
    }
    context.set_rip(stack(rsp));
    context.set_rsp(rsp.wrapping_add(8));
    Some(())
}
