//! 16 bit Windows programs (NE, Windows 3.x), issue #95. The CPU runs their code natively in compatibility mode:
//! each segment gets a descriptor in an LDT of the program (`cpu/ldt.rs`), in the memory of a 32 bit program
//! (`elf32.rs`). Stack and data segments are marked 32 bit, so `iretq` restores the whole stack pointer.
//!
//! The program calls KERNEL, USER and GDI through thunks that raise `int 0x80` (`api.rs`); its `int 21h` faults and
//! is served as a DOS call (`dos.rs`).

mod api;
mod controls;
mod dialog;
mod dos;
mod format;
mod gdi;
mod image;
mod kernel;
mod memory;
mod menus;
mod messages;
mod resources;
mod user;

pub(super) use image::is_ne;

use super::*;
use alloc::collections::BTreeSet;
use api::{Call, Far, Registers};
use image::selector;
use memory::{Ldt, descriptor, segment_base};

/// Where segment `n` lies in the program's memory: `SEGMENTS + n * 64 KiB`.
const SEGMENTS: u64 = 0x1000_0000;
/// The error code of the general protection fault that `int 21h` raises.
const INT21_ERROR: u64 = 0x21 << 3 | 2;
/// The carry flag.
const CARRY: u64 = 1;

/// What a 16 bit program has in addition to a process.
pub(super) struct Win16 {
    /// The descriptors, entry 0 empty. Only the program's one thread changes them, inside a call.
    ldt: Ldt,
    data: u16,
    psp: u16,
    environment: u16,
    /// A segment for structures the kernel hands to the program.
    scratch: u16,
    path: String,
    /// The code segment of the thunks, the only one `int 0x80` may come from.
    thunks: u16,
    stack_size: u16,
    stack_top: u32,
    local: memory::Local,
    /// The LDT indexes of the global blocks.
    globals: BTreeSet<usize>,
    windows: user::Windows,
    /// Menus, dialog templates and string tables of the program's file.
    resources: Vec<resources::Resource>,
}

/// How the first thread starts.
pub(super) struct Start {
    pub frame: Frame,
    /// DS and ES.
    pub data: [u16; 2],
    pub ldt: Ldt,
}

/// Checks of the local heap, for `selftest`.
pub(super) fn selftest() -> bool {
    memory::selftest() && format::selftest()
}

impl Process {
    /// Loads an NE program. The file is untrusted.
    pub(super) fn load_win16(&mut self, file: &[u8], arguments: &[&str]) -> Result<Start, &'static str> {
        const FULL: &str = "not enough memory for the program's segments";
        let image = image::parse(file)?;
        self.prepare_compat()?;
        let ldt = memory::empty_ldt();
        let thunks = image::Segment { data: api::thunks(), code: true };
        let mut index = 0;
        for segment in image.segments.iter().chain([&thunks]) {
            index += 1;
            let base = segment_base(index);
            self.copy_in(BASE + base, &segment.data, !segment.code, segment.code)?;
            ldt[index].store(descriptor(base, segment.data.len(), segment.code), Ordering::Relaxed);
        }
        let (cs, ip) = image.entry;
        let (ss, sp) = image.stack;
        let data = selector(if image.data == 0 { ss } else { image.data } as usize);
        self.win16 = Some(Win16 {
            ldt: ldt.clone(),
            data,
            psp: 0,
            environment: 0,
            scratch: 0,
            path: String::new(),
            thunks: image::thunk_selector(image.segments.len()),
            stack_size: image.stack_size,
            stack_top: sp,
            local: memory::Local::new(image.heap),
            globals: BTreeSet::new(),
            windows: user::Windows::default(),
            resources: image.resources,
        });
        let path = String::from(arguments.first().copied().unwrap_or_default()).replace('/', "\\");
        // the environment: variables, an empty string, then the number of strings after it and the program's path
        let mut environment = b"PATH=C:\\WINDOWS\0\0\x01\0".to_vec();
        environment.extend_from_slice(path.as_bytes());
        environment.push(0);
        let environment_at = self.add_segment(environment.len(), false).ok_or(FULL)?;
        let psp_at = self.add_segment(256, false).ok_or(FULL)?;
        let scratch = self.add_segment(64, false).ok_or(FULL)?;
        let psp = program_prefix(arguments, selector(environment_at));
        self.copy_in(BASE + segment_base(environment_at), &environment, true, false)?;
        self.copy_in(BASE + segment_base(psp_at), &psp, true, false)?;
        let win16 = self.win16.as_mut().ok_or(FULL)?;
        (win16.environment, win16.psp) = (selector(environment_at), selector(psp_at));
        (win16.scratch, win16.path) = (selector(scratch), path);
        let psp = win16.psp;
        let mut frame = Frame::user(ip as u64, sp as u64);
        frame.set_segments(selector(cs as usize) as u64, selector(ss as usize) as u64);
        // as Windows starts a task: BX stack size, CX heap size, DI instance handle
        frame.saved[13] = image.stack_size as u64;
        frame.saved[12] = image.heap_size as u64;
        frame.saved[9] = kernel::INSTANCE as u64;
        Ok(Start { frame, data: [data, psp], ldt })
    }

    /// Where `length` bytes at `segment:offset` of the program are, if they lie inside one of its segments.
    fn segment_address(&mut self, segment: u16, offset: u32, length: usize, write: bool) -> Option<u64> {
        if segment & 4 == 0 {
            return None;
        }
        let d = self.win16.as_ref()?.ldt.get((segment >> 3) as usize)?.load(Ordering::Relaxed);
        let limit = d & 0xFFFF | (d >> 48 & 0xF) << 16;
        let base = d >> 16 & 0xFF_FFFF | (d >> 56) << 24;
        let end = (offset as u64).checked_add(length as u64)?;
        if d == 0 || end > limit + 1 || offset as u64 > limit {
            return None;
        }
        // code segments are not written
        if write && d & 1 << 43 != 0 {
            return None;
        }
        let address = BASE + base + offset as u64;
        self.accessible(address, length as u64, write).then_some(address)
    }

    /// The bytes of the program's string up to `end`, which has to be inside the segment and the limit.
    fn win16_string_to(&mut self, at: Far, end: u8, limit: usize) -> Option<Vec<u8>> {
        let mut text = Vec::new();
        for i in 0..limit as u32 {
            let address = self.segment_address(at.segment, at.offset as u32 + i, 1, false)?;
            // SAFETY: a byte of the program's readable memory, checked
            match unsafe { *(address as *const u8) } {
                b if b == end => return Some(text),
                b => text.push(b),
            }
        }
        None
    }

    fn win16_string(&mut self, at: Far, limit: usize) -> Option<Vec<u8>> {
        self.win16_string_to(at, 0, limit)
    }

    fn win16_write(&mut self, at: Far, data: &[u8]) -> Option<()> {
        if data.is_empty() {
            return Some(());
        }
        let address = self.segment_address(at.segment, at.offset as u32, data.len(), true)?;
        // SAFETY: the range is the program's writable memory (checked), `data` is the kernel's own
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), address as *mut u8, data.len()) };
        Some(())
    }
}

/// The program segment prefix: the environment's selector at 2Ch and the command line at 80h (length, text, CR).
fn program_prefix(arguments: &[&str], environment: u16) -> [u8; 256] {
    let mut psp = [0u8; 256];
    psp[..2].copy_from_slice(&[0xCD, 0x20]);
    psp[0x2C..0x2E].copy_from_slice(&environment.to_le_bytes());
    let line = arguments.get(1..).unwrap_or_default().join(" ");
    let length = line.len().min(126);
    psp[0x80] = length as u8;
    psp[0x81..0x81 + length].copy_from_slice(&line.as_bytes()[..length]);
    // Windows ends the line with NUL, DOS with a carriage return: both are read
    psp[0x81 + length] = 0;
    psp
}

/// Runs the window procedure on the program's stack; it returns into the thunk that made the call.
fn enter(process: &mut Process, frame: &mut Frame, thunk: u16, e: api::Enter) -> Option<()> {
    let (window, message, wparam, lparam) = e.message;
    let mut words = Vec::new();
    words.extend(e.result);
    let thunks = frame.cs as u16;
    // the thunk's `retf`, or the stub behind it: it returns the value kept or calls the function again
    let back = thunk.checked_add(if e.result.is_some() || e.again { 11 } else { 8 })?;
    words.extend([window, message, wparam, (lparam >> 16) as u16, lparam as u16, thunks, back]);
    // as pushed: the last word is at the lowest address
    let data: Vec<u8> = words.iter().rev().flat_map(|w| w.to_le_bytes()).collect();
    let sp = (frame.rsp as u32).checked_sub(data.len() as u32)?;
    process.win16_write(Far { segment: frame.ss() as u16, offset: u16::try_from(sp).ok()? }, &data)?;
    frame.rsp = sp as u64;
    frame.cs = e.procedure.segment as u64;
    frame.rip = e.procedure.offset as u64;
    frame.saved[14] = process.win16.as_ref()?.data as u64; // exported procedures may load DS from AX
    Some(())
}

/// Whether the program may run code at `segment:offset` (else `iretq` would fault in the kernel's name).
fn executable(process: &Process, at: Far) -> bool {
    let Some(win16) = process.win16.as_ref() else { return false };
    let d = win16.ldt.get((at.segment >> 3) as usize).map_or(0, |d| d.load(Ordering::Relaxed));
    let limit = d & 0xFFFF | (d >> 48 & 0xF) << 16;
    at.segment & 7 == 7 && d & 1 << 43 != 0 && at.offset as u64 <= limit
}

/// `int 0x80` from a 16 bit program: a function of its thunks. None if the thread is not one of a 16 bit program.
/// Interrupts are off; true if the thread has ended.
pub(super) fn syscall(frame: &mut Frame) -> Option<bool> {
    let process = current().filter(|p| p.win16.is_some())?;
    // the process outlives this call: `run` waits for its thread
    let own: &Own = unsafe { &*Arc::as_ptr(&process.own) };
    let index = frame.saved[14] as u32;
    let data = cpu::ldt::data_segments();
    // a thunk's `int 0x80` returns to its byte 8; one anywhere else in the program's code ends it
    let thunk = u16::try_from(frame.rip).ok().and_then(|ip| ip.checked_sub(8)).filter(|&at| {
        at as usize % api::THUNK_BYTES == 0 && frame.cs as u16 == process.win16.as_ref().map_or(0, |w| w.thunks)
    });
    let Some(thunk) = thunk else {
        cpu::sti();
        println!("win16: int 80h outside the thunks");
        cpu::cli();
        end(255);
        return Some(true);
    };
    cpu::sti();
    own.lock();
    let mut call = Call {
        ss: frame.ss() as u16,
        sp: frame.rsp as u32,
        registers: Registers {
            bx: frame.saved[13] as u16,
            cx: frame.saved[12] as u16,
            si: frame.saved[10] as u16,
            di: frame.saved[9] as u16,
            es: data[1],
        },
        enter: None,
        process,
    };
    let mut result = api::call(&mut call, index);
    let (registers, procedure) = (call.registers, call.enter.take());
    let process = call.process;
    if let (Some(value), Some(e)) = (result, procedure) {
        // the thunk must be the one the call came through, and the procedure code of the program
        if !executable(process, e.procedure) || enter(process, frame, thunk, e).is_none() {
            println!("win16: the window procedure cannot be run");
            result = None;
        } else {
            result = Some(value);
        }
    } else if let Some(value) = result {
        frame.saved[14] = (value & 0xFFFF) as u64; // ax
        frame.saved[11] = (value >> 16) as u64; // dx
    }
    own.unlock();
    cpu::cli();
    Some(match result {
        Some(_) => {
            (frame.saved[13], frame.saved[12]) = (registers.bx as u64, registers.cx as u64);
            (frame.saved[10], frame.saved[9]) = (registers.si as u64, registers.di as u64);
            reload(process_ldt(), [data[0], registers.es]);
            killed(frame)
        }
        None => {
            end(255);
            true
        }
    })
}

/// The running program's table.
fn process_ldt() -> Option<Ldt> {
    current().and_then(|p| p.win16.as_ref().map(|w| w.ldt.clone()))
}

/// The call may have changed the table, and the thread may run on another CPU now: the table and DS and ES are
/// loaded anew. Interrupts are off.
fn reload(ldt: Option<Ldt>, data: [u16; 2]) {
    if let Some(ldt) = ldt {
        cpu::ldt::reload(&ldt, data);
    }
}

/// A CPU exception of a 16 bit program that is a DOS call (`int 21h`): it is served and the program goes on behind
/// it. None if it is none; true if the thread has ended.
pub(super) fn dos_call(frame: &mut Frame) -> Option<bool> {
    let process = current().filter(|p| p.win16.is_some())?;
    if frame.vector != 13 || frame.error != INT21_ERROR {
        return None;
    }
    let own: &Own = unsafe { &*Arc::as_ptr(&process.own) };
    let data = cpu::ldt::data_segments();
    let mut r = dos::Registers {
        ax: frame.saved[14] as u16,
        bx: frame.saved[13] as u16,
        cx: frame.saved[12] as u16,
        dx: frame.saved[11] as u16,
        ds: data[0],
        es: data[1],
        carry: false,
    };
    cpu::sti();
    own.lock();
    let served = process.dos(&mut r);
    if served.is_none() {
        // the program ends: what it wrote is stored, as DOS closes its handles
        for descriptor in 3..3 + process.files.len() as u64 {
            process.close(descriptor);
        }
    }
    own.unlock();
    cpu::cli();
    if served.is_none() {
        end((r.ax & 0xFF) as i32);
        return Some(true);
    }
    frame.rip += 2; // CD 21
    // the interrupt stub takes a nonzero error slot for the flag of a thread to release
    frame.error = 0;
    frame.rflags = frame.rflags & !CARRY | r.carry as u64;
    (frame.saved[14], frame.saved[13]) = (r.ax as u64, r.bx as u64);
    (frame.saved[12], frame.saved[11]) = (r.cx as u64, r.dx as u64);
    reload(process_ldt(), [r.ds, r.es]);
    Some(killed(frame))
}
