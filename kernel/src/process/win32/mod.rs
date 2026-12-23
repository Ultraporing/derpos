//! 32 bit Windows console programs (PE32, #235), run by the CPU in compatibility mode on the page tables of a 32 bit
//! program (`elf32.rs`). Every import is a stub of 16 bytes that puts its number into EAX, raises `int 0x80` and
//! returns as the function's calling convention wants. The call reads the arguments from the program's stack, turns
//! its addresses into the kernel's and hands them to the Windows layer of 64 bit programs (`winapi`), with a stack
//! frame made up for the arguments past the fourth. Only the functions of `table.rs` are there. DLL files of the
//! program and the C runtimes are loaded with it (`dlls.rs`).

mod calls;
mod dlls;
mod image;
mod local;
mod modules;
mod start;
mod stubs;
mod table;

pub(super) use image::is_pe32;

use super::*;

/// What a 32 bit Windows program has in addition to a process.
pub(super) struct Win32 {
    /// The names of the imports by stub number; a number past `FUNCTIONS` is one of these that nothing provides.
    missing: Vec<String>,
    image: u32,
    modules: Vec<dlls::Module>,
    /// The indices of `TlsAlloc` that are taken.
    tls_taken: u64,
}

/// How the first thread starts.
pub(super) struct Start {
    pub entry: u64,
    pub stack: u64,
    /// The descriptor FS names: the thread environment block.
    pub tls: u64,
    pub teb: u64,
}

/// Where the image may lie, and where it goes if its own place is not there.
const WINDOW: core::ops::Range<u64> = 0x40_0000..0x3000_0000;
const FALLBACK: u32 = 0x40_0000;
/// Pages the loader puts below the image: the thread environment block (at `WIN_AREA`, as for 64 bit programs), the
/// process block, the command lines and the frame of the calls.
const TEB: u64 = 0x1_0000;
const PEB: u64 = 0x1_1000;
/// Where in the page of the process block its process parameters lie.
const PARAMETERS: u64 = 0x800;
/// Where `set_arguments` of the 64 bit layer puts the wide command line (`winapi`: `SCRATCH`).
const SCRATCH: u64 = 0x1_2000;
const FRAME: u64 = 0x1_4000;
const LINE: u64 = FRAME + 0x800;
/// The stubs, and the stack above.
const STUBS: u64 = 0x3F00_0000;
const MAPPINGS: u64 = 0x4000_0000;
const STACK_TOP: u64 = 0xC000_0000;
const STUB: usize = 16;

impl Process {
    /// Loads a PE32 program and its DLLs, which `fetch` reads. All files are untrusted.
    pub(super) fn load_win32(
        &mut self,
        file: &[u8],
        arguments: &[&str],
        fetch: dlls::Fetch<'_>,
    ) -> Result<Start, &'static str> {
        let mut image = image::load(file, WINDOW, FALLBACK)?;
        self.prepare_compat()?;
        let mut loader = dlls::Loader::new(arguments.first().copied().unwrap_or(""), fetch);
        for import in core::mem::take(&mut image.imports) {
            let address = loader.resolve(&import.dll, &import.name, 0)?;
            let slot = import.slot as usize;
            image.data[slot..slot + 4].copy_from_slice(&address.to_le_bytes());
        }
        let tls_array = {
            // the program's thread local storage comes first, as on Windows
            let mut all: Vec<&mut image::Image> = core::iter::once(&mut image).chain(&mut loader.images).collect();
            self.load_tls(&mut all)?
        };
        let mut calls = Vec::new();
        for &index in &loader.order {
            start::calls_of(&loader.images[index], true, &mut calls);
        }
        start::calls_of(&image, false, &mut calls);
        let mut code = core::mem::take(&mut loader.stubs.code);
        let mut entry = image.entry;
        if !calls.is_empty() {
            entry = STUBS as u32 + code.len() as u32;
            code.extend_from_slice(&start::code(entry, &calls, image.entry));
        }
        self.copy_in(BASE + STUBS, &code, false, true)?;
        for loaded in core::iter::once(&image).chain(&loader.images) {
            self.place_image(loaded)?;
        }
        for page in [TEB, PEB, SCRATCH, FRAME] {
            self.map(BASE + page, true, false)?;
        }
        let mut at = STACK_TOP - STACK_SIZE;
        while at < STACK_TOP {
            self.map(BASE + at, true, false)?;
            at += PAGE;
        }
        // the entry point may return: that ends the program with what is in EAX
        let stack = (STACK_TOP - 32) & !15;
        self.copy_in(BASE + stack - 4, &(STUBS as u32).to_le_bytes(), true, false)?;
        // the thread environment block: exception list, stack, itself, the process block
        for (offset, value) in [(0, u32::MAX as u64), (4, STACK_TOP), (8, STACK_TOP - STACK_SIZE)] {
            self.copy_in(BASE + TEB + offset, &(value as u32).to_le_bytes(), true, false)?;
        }
        self.copy_in(BASE + TEB + 0x18, &(TEB as u32).to_le_bytes(), true, false)?;
        self.copy_in(BASE + TEB + 0x30, &(PEB as u32).to_le_bytes(), true, false)?;
        self.copy_in(BASE + TEB + 0x2C, &tls_array.to_le_bytes(), true, false)?;
        self.copy_in(BASE + PEB + 8, &image.base.to_le_bytes(), true, false)?;
        // the process parameters, all zero: the C runtime reads their flags when it ends
        self.copy_in(BASE + PEB + 0x10, &((PEB + PARAMETERS) as u32).to_le_bytes(), true, false)?;
        let line = arguments.join(" ");
        let mut narrow: Vec<u8> = line.bytes().take(1000).collect();
        narrow.push(0);
        self.copy_in(BASE + LINE, &narrow, true, false)?;
        self.set_arguments(arguments, &line)?;
        self.cmdline = BASE + LINE;
        self.windows = true;
        (self.brk, self.brk_limit) = (BASE + MAPPINGS, BASE + MAPPINGS);
        self.next_mapping = BASE + MAPPINGS;
        self.map_limit = BASE + STACK_TOP - STACK_SIZE - PAGE;
        self.gs_base = BASE + TEB;
        let (missing, modules) = (loader.stubs.names, loader.modules);
        self.win32 = Some(Win32 { missing, image: image.base, modules, tls_taken: 0 });
        let descriptor = cpu::UserDesc { entry: u32::MAX, base: TEB as u32, limit: 0xFFF, flags: 0x41 };
        let tls = descriptor.descriptor().ok_or("no segment for the thread environment block")?;
        Ok(Start { entry: entry as u64, stack: stack - 4, tls, teb: BASE + TEB })
    }

    /// The headers and then the sections, each with its rights.
    fn place_image(&mut self, image: &image::Image) -> Result<(), &'static str> {
        let base = image.base as u64;
        self.copy_in(BASE + base, &image.data[..image.headers as usize], false, false)?;
        for s in &image.sections {
            let start = BASE + base + s.rva;
            let mut page = start & !(PAGE - 1);
            while page < start + s.length {
                self.map(page, s.write, s.execute)?;
                page += PAGE;
            }
            let (from, to) = (s.rva as usize, (s.rva + s.length) as usize);
            self.copy_in(start, &image.data[from..to], s.write, s.execute)?;
        }
        Ok(())
    }
}

/// `int 0x80` from a 32 bit Windows program: a function of its stubs. None if the thread is not one of such a program.
/// Interrupts are off; true if the thread has ended.
pub(super) fn syscall(frame: &mut Frame) -> Option<bool> {
    let process = current().filter(|p| p.win32.is_some())?;
    // the process outlives this call: `run` waits for its thread
    let own: &Own = unsafe { &*Arc::as_ptr(&process.own) };
    cpu::sti();
    own.lock();
    let outcome = calls::call(process, frame.saved[14] as u32, frame.rsp as u32 as u64, frame.saved[12]);
    own.unlock();
    cpu::cli();
    Some(match outcome {
        Ok(result) => {
            frame.saved[14] = result as u32 as u64;
            killed(frame)
        }
        Err(code) => {
            end(code);
            true
        }
    })
}
