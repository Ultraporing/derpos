//! Undoing a function's prolog with its unwind codes: the registers of its caller, and the language handler.

use super::context::Context;
use super::epilog;
use super::image::{Function, Image};

pub const UNW_FLAG_EHANDLER: u32 = 1;
pub const UNW_FLAG_UHANDLER: u32 = 2;
const CHAIN: u8 = 4;
const CHAIN_LIMIT: u32 = 32;

/// What unwinding one frame found.
pub struct Frame {
    /// The language handler (an address) or 0.
    pub handler: u64,
    /// Its data, behind the handler's address in the unwind information.
    pub data: u64,
    /// The establisher frame: the stack pointer after the prolog, or the frame register less its offset.
    pub frame: u64,
}

/// The number of 2 byte slots an unwind code takes, or None for one that is not known.
fn slots(operation: u8, info: u8, version: u8) -> Option<u64> {
    Some(match operation {
        0 | 2 | 3 | 10 => 1,
        1 => 2 + u64::from(info != 0),
        4 | 8 => 2,
        5 | 9 => 3,
        6 if version == 2 => 1, // an epilog description: `epilog` reads the code instead
        _ => return None,
    })
}

/// A word of the stack of the program: the context says where it lies.
pub fn stack(address: u64) -> u64 {
    unsafe { (address as *const u64).read_unaligned() }
}

/// The entry of the function that `function` is a part of: a part has chained unwind information.
pub fn primary(image: &Image, mut function: Function) -> Option<Function> {
    for _ in 0..CHAIN_LIMIT {
        let info = u64::from(function.unwind & !1);
        if image.byte(info)? >> 3 & CHAIN == 0 {
            return Some(function);
        }
        let count = u64::from(image.byte(info + 2)?);
        function = image.function_in(info + 4 + (count + 1 & !1) * 2)?;
    }
    None
}

/// Unwinds the function `function` once, at `pc`, so that `context` holds the caller's registers afterwards.
/// `kind` says which handlers are wanted (`UNW_FLAG_EHANDLER`, `UNW_FLAG_UHANDLER`, or 0). None: the unwind
/// information is damaged; `context` is then not to be used.
pub fn virtual_unwind(kind: u32, image: &Image, pc: u64, function: Function, context: &mut Context) -> Option<Frame> {
    let mut offset = pc.checked_sub(image.base + u64::from(function.begin)).unwrap_or(u64::MAX);
    let mut info = u64::from(function.unwind & !1);
    let mut rsp = context.rsp();
    let mut frame = rsp;
    let (mut first, mut in_prolog, mut machine_frame, mut chain) = (true, false, false, 0);
    loop {
        let head = image.byte(info)?;
        let (version, flags) = (head & 7, head >> 3);
        if version == 0 || version > 2 {
            return None;
        }
        let (prolog, count) = (u64::from(image.byte(info + 1)?), u64::from(image.byte(info + 2)?));
        let (frame_register, frame_offset) = {
            let byte = image.byte(info + 3)?;
            (byte & 15, u64::from(byte >> 4) * 16)
        };
        let codes = info + 4;
        let tail = codes + (count + 1 & !1) * 2;
        if !image.contains(codes, tail - codes) {
            return None;
        }
        if first {
            in_prolog = offset < prolog;
            if frame_register != 0 && !in_prolog {
                frame = context.register(frame_register).wrapping_sub(frame_offset);
            }
            if !in_prolog && epilog::finish(image, pc, &function, frame_register, context).is_some() {
                return Some(Frame { handler: 0, data: 0, frame });
            }
            first = false;
        }
        let mut i = 0;
        while i < count {
            let (position, byte) = (u64::from(image.byte(codes + i * 2)?), image.byte(codes + i * 2 + 1)?);
            let (operation, value) = (byte & 15, byte >> 4);
            let width = slots(operation, value, version)?;
            if i + width > count {
                return None;
            }
            let slot = |n: u64| image.word(codes + (i + n) * 2).map(u64::from);
            // a code of the prolog only counts once the prolog has got that far
            let done = offset >= prolog || position <= offset;
            match operation {
                0 if done => {
                    context.set_register(value, stack(rsp));
                    rsp = rsp.wrapping_add(8);
                }
                1 if done => {
                    let size = if value == 0 { slot(1)? * 8 } else { slot(1)? | slot(2)? << 16 };
                    rsp = rsp.wrapping_add(size);
                }
                2 if done => rsp = rsp.wrapping_add(u64::from(value) * 8 + 8),
                3 if done => rsp = context.register(frame_register).wrapping_sub(frame_offset),
                4 if done => context.set_register(value, stack(rsp.wrapping_add(slot(1)? * 8))),
                5 if done => {
                    let at = rsp.wrapping_add(slot(1)? | slot(2)? << 16);
                    context.set_register(value, stack(at));
                }
                8 | 9 if done => {
                    let far = operation == 9;
                    let distance = if far { slot(1)? | slot(2)? << 16 } else { slot(1)? * 16 };
                    let at = rsp.wrapping_add(distance);
                    context.set_xmm(value, stack(at), stack(at + 8));
                }
                10 if done => {
                    // a hardware frame: [error code,] rip, cs, rflags, rsp, ss
                    let at = rsp.wrapping_add(u64::from(value != 0) * 8);
                    context.set_rip(stack(at));
                    rsp = stack(at.wrapping_add(24));
                    machine_frame = true;
                }
                _ => {}
            }
            i += width;
        }
        if flags & CHAIN != 0 {
            chain += 1;
            if chain > CHAIN_LIMIT {
                return None;
            }
            let parent = image.function_in(tail)?;
            info = u64::from(parent.unwind & !1);
            offset = u64::MAX; // the prolog of the parent is done
            continue;
        }
        let wanted = u32::from(flags) & kind != 0 && !in_prolog;
        let (handler, data) = if wanted {
            let rva = u64::from(image.dword(tail)?);
            if !image.contains(rva, 1) {
                return None;
            }
            (image.base + rva, image.base + tail + 4)
        } else {
            (0, 0)
        };
        if !machine_frame {
            context.set_rip(stack(rsp));
            rsp = rsp.wrapping_add(8);
        }
        context.set_rsp(rsp);
        return Some(Frame { handler, data, frame });
    }
}

/// A frame of a function that has no entry: it does not use the stack, the return address is on top.
pub fn leaf(context: &mut Context) -> Frame {
    let rsp = context.rsp();
    context.set_rip(stack(rsp));
    context.set_rsp(rsp.wrapping_add(8));
    Frame { handler: 0, data: 0, frame: rsp }
}
