//! `GetThreadContext` and `SetThreadContext` (and derpbase's `DerpSetDebugRegisters`): every part of a CONTEXT, of the
//! calling thread, of another one, which is stopped for it, or of the first thread of a child. Nothing of what a program
//! hands in is taken as it is: of the flags only the user's ones count, the segment registers stay the thread's own,
//! an instruction pointer that is no address faults in the program, debug registers hold only its own addresses, and
//! vector state only what the thread has room for, without the bits that would fault.

use super::*;
use crate::cpu::Frame;
use crate::process::fsave;
use crate::task::{self, Control, VectorState, Watches};
use alloc::vec::Vec;

const CONTROL: u32 = 1;
const INTEGER: u32 = 2;
const SEGMENTS: u32 = 4;
const FLOATING_POINT: u32 = 8;
const DEBUG_REGISTERS: u32 = 0x10;
/// ExtendedRegisters of a 32 bit CONTEXT.
const EXTENDED: u32 = 0x20;
const XSTATE: u32 = 0x40;
/// CF, PF, AF, ZF, SF, TF, DF, OF, RF, AC and ID; a program's IF, IOPL, NT, VM and VIF do not count.
const USER_FLAGS: u64 = 0x25_0DD5;
/// The longest XSTATE area that is read: the header and every component there is.
const LONGEST: usize = 0x4000;
const HEADER: usize = 64;

/// Where the parts of a CONTEXT are.
struct Layout {
    size: usize,
    flags: usize,
    architecture: u32,
    /// Dr0 to Dr3, Dr6 and Dr7.
    debug: usize,
    width: usize,
    /// rax, rcx, rdx, rbx, rbp, rsi, rdi and r8 to r15: the offset and the place in the frame.
    integer: &'static [(usize, usize)],
    /// rbp belongs to the control registers of a 32 bit CONTEXT.
    frame_pointer: Option<usize>,
    ip: usize,
    sp: usize,
    eflags: usize,
    cs: usize,
    ss: usize,
    /// DS, ES, FS, GS.
    data: [usize; 4],
    /// The FXSAVE area and how much of it holds registers.
    fxsave: usize,
    registers: usize,
}

const WIDE: Layout = Layout {
    size: 0x4D0,
    flags: 0x30,
    architecture: 0x10_0000,
    debug: 0x48,
    width: 8,
    integer: &[
        (0x78, 14),
        (0x80, 12),
        (0x88, 11),
        (0x90, 13),
        (0xA0, 8),
        (0xA8, 10),
        (0xB0, 9),
        (0xB8, 7),
        (0xC0, 6),
        (0xC8, 5),
        (0xD0, 4),
        (0xD8, 3),
        (0xE0, 2),
        (0xE8, 1),
        (0xF0, 0),
    ],
    frame_pointer: None,
    ip: 0xF8,
    sp: 0x98,
    eflags: 0x44,
    cs: 0x38,
    ss: 0x42,
    data: [0x3A, 0x3C, 0x3E, 0x40],
    fxsave: 0x100,
    registers: 416,
};

const NARROW: Layout = Layout {
    size: 0x2CC,
    flags: 0,
    architecture: 0x1_0000,
    debug: 4,
    width: 4,
    integer: &[(0x9C, 9), (0xA0, 10), (0xA4, 13), (0xA8, 11), (0xAC, 12), (0xB0, 14)],
    frame_pointer: Some(0xB4),
    ip: 0xB8,
    sp: 0xC4,
    eflags: 0xC0,
    cs: 0xBC,
    ss: 0xC8,
    data: [0x98, 0x94, 0x90, 0x8C],
    fxsave: 0xCC,
    registers: 288,
};
/// FloatSave of a 32 bit CONTEXT, in FSAVE's form.
const FSAVE: usize = 0x1C;

/// A CONTEXT in the kernel: its bytes and, with CONTEXT_XSTATE, the area behind it.
struct Held {
    bytes: [u8; 0x4D0],
    area: Vec<u8>,
}

fn word(bytes: &[u8], at: usize, width: usize) -> u64 {
    let mut value = [0u8; 8];
    value[..width].copy_from_slice(&bytes[at..at + width]);
    u64::from_le_bytes(value)
}

fn put(bytes: &mut [u8], at: usize, value: u64, width: usize) {
    bytes[at..at + width].copy_from_slice(&value.to_le_bytes()[..width]);
}

/// The registers of a thread, with its debug registers, into a CONTEXT: the parts `wanted`.
fn fill(layout: &Layout, held: &mut Held, wanted: u32, frame: &Frame, state: &VectorState, watches: Watches) {
    let (wide, width, bytes) = (layout.width == 8, layout.width, &mut held.bytes);
    if wanted & CONTROL != 0 {
        for (at, value) in [(layout.ip, frame.rip), (layout.sp, frame.rsp)] {
            put(bytes, at, value, width);
        }
        put(bytes, layout.eflags, frame.rflags, 4);
        put(bytes, layout.cs, frame.cs, 2);
        put(bytes, layout.ss, frame.ss(), 2);
        if let Some(at) = layout.frame_pointer {
            put(bytes, at, frame.saved[8], width);
        }
    }
    if wanted & INTEGER != 0 {
        for &(at, from) in layout.integer {
            put(bytes, at, frame.saved[from], width);
        }
    }
    if wanted & SEGMENTS != 0 {
        // as the exceptions report them: FS names the thread's block in a 32 bit program
        let fs = if wide { 0 } else { crate::cpu::TLS_ENTRY as u64 * 8 + 3 };
        let gs = if wide { frame.ss() } else { 0 };
        for (at, value) in layout.data.into_iter().zip([frame.ss(), frame.ss(), fs, gs]) {
            put(bytes, at, value, 2);
        }
    }
    let image = state.legacy();
    let registers = layout.registers;
    if wide && wanted & FLOATING_POINT != 0 {
        bytes[layout.fxsave..][..registers].copy_from_slice(&image[..registers]);
        bytes[0x34..0x38].copy_from_slice(&image[24..28]);
    }
    if !wide && wanted & FLOATING_POINT != 0 {
        bytes[FSAVE..FSAVE + fsave::SIZE].copy_from_slice(&fsave::from_fxsave(&image));
    }
    if !wide && wanted & EXTENDED != 0 {
        bytes[layout.fxsave..][..registers].copy_from_slice(&image[..registers]);
    }
    if wanted & DEBUG_REGISTERS != 0 {
        let values = watches.address.into_iter().chain([watches.status, watches.control]);
        for (i, value) in values.enumerate() {
            put(bytes, layout.debug + i * width, value, width);
        }
    }
    if wanted & XSTATE != 0 && held.area.len() >= HEADER {
        let asked = word(&held.area, 0, 8) & task::permitted_state();
        let mut written = 0;
        for number in 2..63 {
            if asked >> number & 1 == 0 {
                continue;
            }
            let (at, size) = crate::cpu::features::component(number);
            if let Some(registers) = state.component(number)
                && let Some(into) = held.area.get_mut(at.wrapping_sub(512)..at.wrapping_sub(512).wrapping_add(size))
            {
                into.copy_from_slice(registers);
                written |= 1 << number;
            }
        }
        held.area[..HEADER].fill(0);
        put(&mut held.area, 0, written, 8);
    }
}

/// The parts `wanted` of a CONTEXT into the registers of a thread; which general registers it set (`task::forced`).
fn apply(layout: &Layout, held: &Held, wanted: u32, permitted: u64, frame: &mut Frame, state: &mut VectorState) -> u32 {
    let mut set = 0;
    let (wide, width, bytes) = (layout.width == 8, layout.width, &held.bytes);
    let value = |at: usize| word(bytes, at, width);
    if wanted & CONTROL != 0 {
        (frame.rip, frame.rsp) = (value(layout.ip), value(layout.sp));
        frame.rflags = word(bytes, layout.eflags, 4) & USER_FLAGS | 0x202;
        set |= task::SET_RIP | task::SET_RSP | task::SET_FLAGS;
        if let Some(at) = layout.frame_pointer {
            frame.saved[8] = value(at);
            set |= 1 << 8;
        }
    }
    if wanted & INTEGER != 0 {
        for &(at, to) in layout.integer {
            frame.saved[to] = value(at);
            set |= 1 << to;
        }
    }
    let registers = layout.registers;
    let mxcsr = |at: usize| word(bytes, at, 4) as u32;
    if wide && wanted & FLOATING_POINT != 0 {
        state.set_legacy(&bytes[layout.fxsave..][..registers], mxcsr(0x34));
    }
    if !wide && wanted & FLOATING_POINT != 0 {
        let mut image = state.legacy();
        let legacy: &[u8; fsave::SIZE] = bytes[FSAVE..FSAVE + fsave::SIZE].try_into().unwrap();
        fsave::into_fxsave(legacy, &mut image);
        let kept = u32::from_le_bytes([image[24], image[25], image[26], image[27]]);
        state.set_legacy(&image[..registers], kept);
    }
    // the FXSAVE form counts over the FSAVE one
    if !wide && wanted & EXTENDED != 0 {
        state.set_legacy(&bytes[layout.fxsave..][..registers], mxcsr(layout.fxsave + 24));
    }
    if wanted & XSTATE != 0 && held.area.len() >= HEADER {
        let present = word(&held.area, 0, 8);
        for number in 2..63 {
            if permitted >> number & 1 == 0 {
                continue;
            }
            let (at, size) = crate::cpu::features::component(number);
            let from = held.area.get(at.wrapping_sub(512)..at.wrapping_sub(512).wrapping_add(size));
            state.set_component(number, from.filter(|_| present >> number & 1 != 0));
        }
    }
    set
}

/// Where the XSTATE area of the program's CONTEXT at `context` lies and how long it is, if it has a CONTEXT_EX.
fn area_of(p: &mut Process, context: u64, size: usize) -> Option<(u64, usize)> {
    let extension = context.checked_add(size as u64)?;
    if !p.accessible(extension, 24, false) {
        return None;
    }
    let mut chunks = [0u8; 24];
    usercopy::read_slice(extension, &mut chunks);
    let chunk = |i: usize| word(&chunks, 4 * i, 4) as u32;
    let (offset, length) = (chunk(4), chunk(5) as usize);
    let back = (size as u32).wrapping_neg();
    let fits = (0x18..0x1000).contains(&offset) && (HEADER..=LONGEST).contains(&length);
    let header = extension.checked_add(u64::from(offset))?;
    (chunk(0) == back && chunk(2) == back && chunk(3) == size as u32 && fits).then_some((header, length))
}

/// The thread of a handle: the caller's own, another one of the program, or the first thread of a child.
fn thread_of(p: &mut Process, handle: u64) -> Result<Arc<Control>, u32> {
    let found = if p.object_kind(handle) == Some(sync::PROCESS) {
        p.child_first_thread(handle)
    } else {
        let object = p.thread_handle(handle).ok_or(6u32)?;
        task::control(Some(object).filter(|&object| object != task::clear_tid()))
    };
    // ERROR_GEN_FAILURE, as Windows says for a thread that has ended
    found.ok_or(31)
}

fn transfer(p: &mut Process, thread: Option<u64>, context: u64, get: bool) -> Result<(), u32> {
    let layout = if p.compat_root == 0 { &WIDE } else { &NARROW };
    let size = layout.size;
    if !p.accessible(context, size as u64, get) {
        return Err(998);
    }
    let flags = usercopy::read::<u32>(context + layout.flags as u64);
    if flags & layout.architecture == 0 {
        return Err(87);
    }
    let mut wanted = flags & !layout.architecture & 0x7F;
    // DerpSetDebugRegisters takes them out of a whole CONTEXT
    let control = match thread {
        Some(handle) => thread_of(p, handle)?,
        None => {
            wanted &= DEBUG_REGISTERS;
            task::control(None).ok_or(31u32)?
        }
    };
    if wanted == 0 {
        return Ok(());
    }
    let mut held = Held { bytes: [0; 0x4D0], area: Vec::new() };
    let mut area = None;
    if wanted & XSTATE != 0 {
        let (at, length) = area_of(p, context, size).ok_or(87u32)?;
        if !p.accessible(at, length as u64, get) {
            return Err(998);
        }
        held.area.try_reserve_exact(length).map_err(|_| 8u32)?;
        held.area.resize(length, 0);
        usercopy::read_slice(at, &mut held.area);
        area = Some(at);
    }
    usercopy::read_slice(context, &mut held.bytes[..size]);
    let permitted = task::permitted_state();
    let mut snapshot = VectorState::with_room(true).ok_or(8u32)?;
    // another thread must be able to get on to where it can stop: it may wait for this process
    let mut watches = Watches::default();
    let mut registers = None;
    p.own.unlock();
    let done = if get {
        control.with_state(|frame, state| {
            snapshot.copy_from(state);
            registers = Some(*frame);
        })
    } else {
        control.set_state(|frame, state| apply(layout, &held, wanted, permitted, frame, state))
    };
    if done.is_some() && !get && wanted & DEBUG_REGISTERS != 0 {
        let value = |i: usize| word(&held.bytes, layout.debug + i * layout.width, layout.width);
        watches = Watches { address: core::array::from_fn(value), status: 0, control: value(5) };
        task::set_control_watches(&control, watches);
    } else if get {
        watches = task::control_watches(&control);
    }
    p.own.lock();
    done.ok_or(31u32)?;
    if !get {
        return Ok(());
    }
    let registers = registers.ok_or(31u32)?;
    fill(layout, &mut held, wanted, &registers, &snapshot, watches);
    // another thread of the program may have taken the memory away meanwhile
    if !p.accessible(context, size as u64, true) {
        return Err(998);
    }
    usercopy::write_slice(context, &held.bytes[..size]);
    if let Some(at) = area {
        if !p.accessible(at, held.area.len() as u64, true) {
            return Err(998);
        }
        usercopy::write_slice(at, &held.area);
    }
    Ok(())
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let (thread, context, get) = match name {
        "GetThreadContext" => (Some(a[0]), a[1], true),
        "SetThreadContext" => (Some(a[0]), a[1], false),
        "DerpSetDebugRegisters" => (None, a[0], false),
        _ => return Done::Next,
    };
    match transfer(p, thread, context, get) {
        Ok(()) => Done::Return(1),
        Err(error) => {
            p.set_error(error);
            Done::Return(0)
        }
    }
}
