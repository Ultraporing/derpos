//! 16 bit Windows programs (NE, Windows 3.x), issue #95. The CPU runs their code natively in compatibility mode:
//! each segment gets a descriptor in an LDT of the program (`cpu/ldt.rs`), in the memory of a 32 bit program
//! (`elf32.rs`). Stack and data segments are marked 32 bit, so `iretq` restores the whole stack pointer.

mod api;
mod image;

pub(super) use image::is_ne;

use super::*;
use image::selector;

/// Where segment `n` lies in the program's memory: `SEGMENTS + n * 64 KiB`.
const SEGMENTS: u64 = 0x1000_0000;
/// The error code of the general protection fault that `int 21h` raises.
const INT21_ERROR: u64 = 0x21 << 3 | 2;

/// What a 16 bit program has in addition to a process.
pub(super) struct Win16 {
    /// The descriptors, entry 0 empty. They do not change while the program runs.
    pub ldt: Arc<[u64]>,
}

/// How the first thread starts.
pub(super) struct Start {
    pub frame: Frame,
    /// DS and ES.
    pub data: [u16; 2],
    pub ldt: Arc<[u64]>,
}

/// A segment descriptor of ring 3, byte granular: 16 bit code, or data whose B bit is set (see above).
fn descriptor(base: u64, length: usize, code: bool) -> u64 {
    let limit = length.clamp(1, 0x1_0000) as u64 - 1;
    // present, ring 3, accessed (the CPU never writes the table); readable code or writable data
    let (access, flags) = if code { (0xFB, 0) } else { (0xF3, 4) };
    limit & 0xFFFF | (base & 0xFF_FFFF) << 16 | access << 40 | (limit >> 16) << 48 | flags << 52 | (base >> 24) << 56
}

impl Process {
    /// Loads an NE program. The file is untrusted.
    pub(super) fn load_win16(&mut self, file: &[u8]) -> Result<Start, &'static str> {
        let image = image::parse(file)?;
        self.prepare_compat()?;
        let mut ldt = alloc::vec![0u64];
        let thunks = image::Segment { data: api::thunks(), code: true };
        for (i, segment) in image.segments.iter().chain([&thunks]).enumerate() {
            let base = SEGMENTS + (i as u64 + 1) * 0x1_0000;
            self.copy_in(BASE + base, &segment.data, !segment.code, segment.code)?;
            ldt.push(descriptor(base, segment.data.len(), segment.code));
        }
        let ldt: Arc<[u64]> = ldt.into();
        self.win16 = Some(Win16 { ldt: ldt.clone() });
        let (cs, ip) = image.entry;
        let (ss, sp) = image.stack;
        let data = match image.data {
            0 => selector(ss as usize),
            n => selector(n as usize),
        };
        let mut frame = Frame::user(ip as u64, sp as u64);
        frame.set_segments(selector(cs as usize) as u64, selector(ss as usize) as u64);
        // as Windows starts a task: BX stack size, CX heap size, DI instance handle
        frame.saved[13] = image.stack_size as u64;
        frame.saved[12] = image.heap_size as u64;
        frame.saved[9] = 1;
        Ok(Start { frame, data: [data, data], ldt })
    }

    /// Where `length` bytes at `segment:offset` of the program are, if they lie inside one of its segments.
    fn segment_address(&mut self, segment: u16, offset: u32, length: usize, write: bool) -> Option<u64> {
        if segment & 4 == 0 {
            return None;
        }
        let d = *self.win16.as_ref()?.ldt.get((segment >> 3) as usize)?;
        let limit = d & 0xFFFF | (d >> 48 & 0xF) << 16;
        let base = d >> 16 & 0xFF_FFFF | (d >> 56) << 24;
        let end = (offset as u64).checked_add(length as u64)?;
        if d == 0 || end == 0 || end - 1 > limit {
            return None;
        }
        let address = BASE + base + offset as u64;
        self.accessible(address, length as u64, write).then_some(address)
    }
}

/// `int 0x80` from a 16 bit program: a function of its thunks. None if the thread is not one of a 16 bit program.
/// Interrupts are off; true if the thread has ended.
pub(super) fn syscall(frame: &mut Frame) -> Option<bool> {
    let process = current().filter(|p| p.win16.is_some())?;
    // the process outlives this call: `run` waits for its thread
    let own: &Own = unsafe { &*Arc::as_ptr(&process.own) };
    let index = frame.saved[14] as u32;
    let (ss, sp) = (frame.ss() as u16, frame.rsp as u32);
    cpu::sti();
    own.lock();
    let result = api::call(process, index, ss, sp);
    own.unlock();
    cpu::cli();
    Some(match result {
        Some(value) => {
            frame.saved[14] = (value & 0xFFFF) as u64; // ax
            frame.saved[11] = (value >> 16) as u64; // dx
            killed(frame)
        }
        None => {
            end(255);
            true
        }
    })
}

/// A CPU exception of a 16 bit program that is a DOS call: `int 21h` with AH=4Ch is how it ends. True if it was
/// one (the thread has ended then).
pub(super) fn dos_call(frame: &Frame) -> bool {
    let is_win16 = current().is_some_and(|p| p.win16.is_some());
    let ax = frame.saved[14] as u16;
    if !is_win16 || frame.vector != 13 || frame.error != INT21_ERROR || ax >> 8 != 0x4C {
        return false;
    }
    end((ax & 0xFF) as i32);
    true
}
