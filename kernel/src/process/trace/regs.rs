//! The registers of a stopped tracee as `ptrace` shows them: Linux's `user_regs_struct` (64 and 32 bit), the
//! FXSAVE, FSAVE and XSAVE forms of the vector state and the debug registers. Nothing a tracer writes is taken as it
//! is: of the flags only the program's own count, the selectors stay, segment bases stay in the program's half,
//! MXCSR loses reserved bits and a debug address outside the program's half is refused.

use super::*;
use crate::cpu::{self, Frame, features};
use crate::process::{END, fsave, signals::USER_FLAGS};
use crate::task::{Control, SET_FLAGS, SET_RIP, SET_RSP, VectorState, Watches};
use alloc::vec;

/// `user_regs_struct`: r15 to rdi (in `GENERAL`), orig_rax, rip, cs, eflags, rsp, ss, fs_base, gs_base, ds, es, fs, gs.
pub(super) const WIDE: usize = 27 * 8;
pub(super) const NARROW: usize = 17 * 4;
/// Where the first fifteen of them are in a `Frame`.
const GENERAL: [usize; 15] = [0, 1, 2, 3, 8, 13, 4, 5, 6, 7, 14, 12, 11, 10, 9];
/// The i386 layout: ebx, ecx, edx, esi, edi, ebp, eax.
const GENERAL32: [usize; 7] = [13, 12, 11, 10, 9, 8, 14];
const LOWER: u64 = 1 << 47;
const EIO: i64 = -5;
const EFAULT: i64 = -14;
const EINVAL: i64 = -22;
const ESRCH: i64 = -3;
const RESUME_FLAG: u64 = 1 << 16;
/// The bytes of an XSAVE image in front of its components, and its header.
const HEADER: usize = 512;

/// Where the general registers of `control` are, as the tracer is to see them.
fn frame_of(control: &Control) -> Result<Frame, i64> {
    control.with_state(|frame, _| *frame).ok_or(ESRCH)
}

/// A copy of the vector state of `control`.
fn state_of(control: &Control) -> Result<VectorState, i64> {
    let mut copy = VectorState::with_room(true).ok_or(-12i64)?;
    control.with_state(|_, state| copy.copy_from(state)).ok_or(ESRCH)?;
    Ok(copy)
}

/// The registers in the wide layout; `stop` gives what is not in the frame.
pub(super) fn wide(control: &Control, stop: &Stop, compat: bool) -> Result<[u8; WIDE], i64> {
    let frame = frame_of(control)?;
    let mut words = [0u64; 27];
    for (word, at) in words.iter_mut().zip(GENERAL) {
        *word = if compat { frame.saved[at] as u32 as u64 } else { frame.saved[at] };
    }
    words[15] = stop.orig_rax;
    words[16] = frame.rip;
    // a 32 bit program sees the selectors Linux would give it
    words[17] = if compat { 0x23 } else { cpu::USER_CODE };
    words[18] = frame.rflags & !(1 << 8);
    words[19] = frame.rsp;
    words[20] = cpu::USER_DATA;
    (words[21], words[22]) = if compat { (0, 0) } else { (stop.fs, stop.gs) };
    if compat {
        (words[23], words[24]) = (cpu::USER_DATA, cpu::USER_DATA);
        (words[25], words[26]) = (stop.selectors[0].into(), stop.selectors[1].into());
    }
    let mut out = [0u8; WIDE];
    out.as_chunks_mut::<8>().0.iter_mut().zip(words).for_each(|(to, w)| *to = w.to_le_bytes());
    Ok(out)
}

/// The i386 layout, which a 32 bit tracer also gets of a 64 bit program (`compat` false): the low halves.
pub(super) fn narrow(control: &Control, stop: &Stop, compat: bool) -> Result<[u8; NARROW], i64> {
    let frame = frame_of(control)?;
    let data = cpu::USER_DATA as u32;
    let mut words = [0u32; 17];
    for (word, at) in words.iter_mut().zip(GENERAL32) {
        *word = frame.saved[at] as u32;
    }
    if compat {
        words[7..11].copy_from_slice(&[data, data, stop.selectors[0].into(), stop.selectors[1].into()]);
    }
    words[11] = stop.orig_rax as u32;
    words[12] = frame.rip as u32;
    words[13] = if compat { 0x23 } else { cpu::USER_CODE as u32 };
    words[14] = frame.rflags as u32 & !(1 << 8);
    words[15] = frame.rsp as u32;
    words[16] = data;
    let mut out = [0u8; NARROW];
    out.as_chunks_mut::<4>().0.iter_mut().zip(words).for_each(|(to, w)| *to = w.to_le_bytes());
    Ok(out)
}

/// Where each register of the i386 layout is in the 64 bit one.
const NARROW_IN_WIDE: [usize; 17] = [5, 11, 12, 13, 14, 4, 10, 23, 24, 25, 26, 15, 16, 17, 18, 19, 20];

/// `PTRACE_POKEUSER` of a 32 bit tracer into a 64 bit program: register `index` of the i386 layout becomes `value`.
pub(super) fn set_low(control: &Control, stop: &mut Stop, index: usize, value: u32) -> Result<(), i64> {
    let mut all = wide(control, stop, false)?;
    let at = NARROW_IN_WIDE.get(index).ok_or(EIO)? * 8;
    // orig_eax is signed: -1 stays -1
    let value = if index == 11 { value as i32 as i64 as u64 } else { value.into() };
    all[at..at + 8].copy_from_slice(&value.to_le_bytes());
    set_wide(control, stop, false, &all)
}

fn flags(frame: &Frame, asked: u64) -> u64 {
    frame.rflags & !(USER_FLAGS | RESUME_FLAG) | asked & (USER_FLAGS | RESUME_FLAG)
}

/// PTRACE_SETREGS of the wide layout; `stop` takes what is not in the frame.
pub(super) fn set_wide(control: &Control, stop: &mut Stop, compat: bool, bytes: &[u8; WIDE]) -> Result<(), i64> {
    let words: [u64; 27] = core::array::from_fn(|i| u64::from_le_bytes(bytes.as_chunks::<8>().0[i]));
    if !compat && (words[21] >= END || words[22] >= END) {
        return Err(EIO);
    }
    control
        .set_state(|frame, _| {
            let mut set = SET_RIP | SET_RSP | SET_FLAGS;
            for (&word, at) in words.iter().zip(GENERAL) {
                frame.saved[at] = word;
                set |= 1 << at;
            }
            (frame.rip, frame.rsp) = (words[16], words[19]);
            frame.rflags = flags(frame, words[18]);
            set
        })
        .ok_or(ESRCH)?;
    stop.orig_rax = words[15];
    if !compat {
        (stop.fs, stop.gs) = (words[21], words[22]);
    }
    Ok(())
}

pub(super) fn set_narrow(control: &Control, stop: &mut Stop, bytes: &[u8; NARROW]) -> Result<(), i64> {
    let words: [u32; 17] = core::array::from_fn(|i| u32::from_le_bytes(bytes.as_chunks::<4>().0[i]));
    control
        .set_state(|frame, _| {
            let mut set = SET_RIP | SET_RSP | SET_FLAGS;
            for (&word, at) in words.iter().zip(GENERAL32) {
                frame.saved[at] = u64::from(word);
                set |= 1 << at;
            }
            (frame.rip, frame.rsp) = (u64::from(words[12]), u64::from(words[15]));
            frame.rflags = flags(frame, u64::from(words[14]));
            set
        })
        .ok_or(ESRCH)?;
    // -1 stays -1
    stop.orig_rax = words[11] as i32 as i64 as u64;
    Ok(())
}

/// Which register set of `PTRACE_GETREGSET`.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Set {
    General,
    /// FXSAVE (a 32 bit tracee: FSAVE).
    Float,
    /// FXSAVE of a 32 bit tracee (NT_PRXFPREG, PTRACE_GETFPXREGS).
    Extended,
    Xsave,
}

/// The components a tracee's XSAVE image shows.
fn shown() -> u64 {
    cpu::xsave_mask()
}

/// The bytes of a register set; None if the processor has none.
pub(super) fn read(control: &Control, stop: &Stop, set: Set, compat: bool) -> Result<Vec<u8>, i64> {
    match set {
        Set::General if compat => Ok(narrow(control, stop, true)?.to_vec()),
        Set::General => Ok(wide(control, stop, false)?.to_vec()),
        Set::Float if compat => Ok(fsave::from_fxsave(&state_of(control)?.legacy())[..108].to_vec()),
        Set::Float | Set::Extended => Ok(state_of(control)?.legacy().to_vec()),
        Set::Xsave => {
            let mask = shown();
            if mask == 0 {
                return Err(-19); // ENODEV
            }
            let size = features::size_of_mask(mask);
            let mut state = state_of(control)?;
            let mut out = vec![0u8; size];
            let image = state.signal_image(mask, 0);
            let length = size.min(image.len());
            out[..length].copy_from_slice(&image[..length]);
            out[..HEADER].copy_from_slice(&{
                let mut head = [0u8; HEADER];
                head[..464].copy_from_slice(&state.legacy()[..464]);
                // the bytes left to software: Linux puts XCR0 there
                head[464..472].copy_from_slice(&mask.to_le_bytes());
                head
            });
            Ok(out)
        }
    }
}

/// Writes a register set from `bytes` (as long as `read` would give it, or shorter).
pub(super) fn write(control: &Control, stop: &mut Stop, set: Set, compat: bool, bytes: &[u8]) -> Result<(), i64> {
    let mut whole = read(control, stop, set, compat)?;
    let length = whole.len().min(bytes.len());
    whole[..length].copy_from_slice(&bytes[..length]);
    match set {
        Set::General if compat => set_narrow(control, stop, whole[..NARROW].try_into().map_err(|_| EINVAL)?),
        Set::General => set_wide(control, stop, false, whole[..WIDE].try_into().map_err(|_| EINVAL)?),
        Set::Float if compat => {
            let mut legacy = [0u8; fsave::SIZE];
            legacy[..108].copy_from_slice(&whole[..108]);
            set_state(control, |state| {
                let mut image = state.legacy();
                fsave::into_fxsave(&legacy, &mut image);
                let mxcsr = u32::from_le_bytes([image[24], image[25], image[26], image[27]]);
                state.set_legacy(&image[..416], mxcsr);
            })
        }
        Set::Float | Set::Extended => set_state(control, |state| {
            let mxcsr = u32::from_le_bytes([whole[24], whole[25], whole[26], whole[27]]);
            state.set_legacy(&whole[..416], mxcsr);
        }),
        Set::Xsave => {
            let mask = shown();
            let present = u64::from_le_bytes(whole[HEADER..HEADER + 8].try_into().unwrap());
            // as Linux: no unknown component and nothing in the rest of the header
            if present & !mask != 0 || whole[HEADER + 8..HEADER + 64].iter().any(|&b| b != 0) {
                return Err(EINVAL);
            }
            set_state(control, |state| {
                let mxcsr = u32::from_le_bytes([whole[24], whole[25], whole[26], whole[27]]);
                state.set_legacy(&whole[..416], mxcsr);
                state.forget(3 & !present);
                for number in 2..63 {
                    if mask >> number & 1 != 0 {
                        let (at, size) = features::component(number);
                        let data = whole.get(at..at + size).filter(|_| present >> number & 1 != 0);
                        state.set_component(number, data);
                    }
                }
            })
        }
    }
}

fn set_state(control: &Control, mut act: impl FnMut(&mut VectorState)) -> Result<(), i64> {
    control
        .set_state(|_, state| {
            act(state);
            0
        })
        .ok_or(ESRCH)
}

/// `u_debugreg[number]` of `struct user`.
pub(super) fn debug_register(control: &Control, number: usize) -> u64 {
    let watches = task::control_watches(control);
    match number {
        0..4 => watches.address[number],
        6 => watches.status,
        7 => watches.control,
        _ => 0,
    }
}

pub(super) fn set_debug_register(control: &Control, number: usize, value: u64) -> Result<(), i64> {
    let mut watches: Watches = task::control_watches(control);
    match number {
        0..4 if value >= LOWER => return Err(EIO),
        0..4 => watches.address[number] = value,
        6 => task::set_control_status(control, value),
        // I/O breakpoints are the kernel's
        7 if (0..4).any(|slot| value >> (16 + 4 * slot) & 3 == 2 && value >> (2 * slot) & 3 != 0) => {
            return Err(EINVAL);
        }
        7 => watches.control = value,
        4 | 5 => return Err(EIO),
        _ => return Err(EFAULT),
    }
    task::set_control_watches(control, watches);
    Ok(())
}
