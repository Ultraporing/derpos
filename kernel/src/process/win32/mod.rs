//! 32 bit Windows console programs (PE32, #235), run by the CPU in compatibility mode on the page tables of a 32 bit
//! program (`elf32.rs`). Every import is a stub of 16 bytes that puts its number into EAX, raises `int 0x80` and
//! returns as the function's calling convention wants. The call reads the arguments from the program's stack, turns
//! its addresses into the kernel's and hands them to the Windows layer of 64 bit programs (`winapi`), with a stack
//! frame made up for the arguments past the fourth. Only the functions of `table.rs` and `table_gui.rs` are there; window
//! procedures are called by the stubs from lists the kernel keeps (`notify.rs`). DLL files of the
//! program and the C runtimes are loaded with it or by `LoadLibrary` (`dlls.rs`, `load.rs`).

mod calls;
mod dlls;
mod faults;
mod image;
mod load;
mod local;
mod modules;
mod notify;
mod spawn;
mod start;
mod stubs;
mod table;
mod table_gui;
mod table_winmm;
mod table_ws2;
mod threads;

pub(super) use image::is_pe32;

use super::*;

/// The address a 32 bit program calls for a function of the DLL `dll`, if DerpOS has it.
pub(in crate::process) fn function_stub(dll: &str, name: &str) -> Option<u32> {
    stubs::Stubs::function(dll, name)
}

/// What a 32 bit Windows program has in addition to a process.
pub(super) struct Win32 {
    image: u32,
    /// The program's own TLS callbacks.
    callbacks: Vec<u32>,
    /// The DLLs and the stubs of the imports.
    loader: dlls::Loader,
    /// The lists of `DllMain` calls, by thread.
    ops: Vec<(u32, Vec<notify::Op>)>,
    /// The blocks of `__declspec(thread)` data that DLLs loaded later got.
    extra_tls: Vec<notify::ExtraTls>,
    /// The indices of `TlsAlloc` that are taken.
    tls_taken: u64,
    /// The `__declspec(thread)` data each thread gets a copy of, by the module's number.
    tls: Vec<Option<Vec<u8>>>,
    /// The code a new thread starts with.
    thread_start: u32,
    /// `KiUserExceptionDispatcher` of derpbase32.dll, where a thread that faulted goes on.
    dispatcher: u32,
    /// The threads the program made that have not ended.
    threads: Vec<threads::Thread>,
    shared: threads::Shared,
}

/// How the first thread starts.
pub(super) struct Start {
    pub entry: u64,
    pub stack: u64,
    /// The descriptor FS names: the thread environment block.
    pub tls: u64,
    pub teb: u64,
    /// The image's entry point, which the start code takes from EAX.
    pub program: u64,
}

impl Start {
    /// The first thread's registers: as on Windows the entry point in EAX and the process block in EBX.
    pub(super) fn frame(&self) -> Frame {
        let mut frame = Frame::user32(self.entry, self.stack);
        (frame.saved[14], frame.saved[13]) = (self.program, PEB);
        frame
    }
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
        program: &str,
        arguments: &[&str],
        line: &str,
        fetch: dlls::Fetch<'_>,
    ) -> Result<Start, &'static str> {
        // the image is built in the kernel's memory first: its reserve stays
        if image::size_of(file).is_some_and(|size| size > crate::mem::spare() as u64) {
            return Err("not enough memory for the program and its DLLs");
        }
        let mut image = image::load(file, WINDOW, FALLBACK)?;
        self.prepare_compat()?;
        let mut loader = dlls::Loader::new(program);
        for import in core::mem::take(&mut image.imports) {
            let address = loader.resolve(&import.dll, &import.name, 0, None, &mut *fetch)?;
            let slot = import.slot as usize;
            image.data[slot..slot + 4].copy_from_slice(&address.to_le_bytes());
        }
        // where faults go: every program has DerpOS's DLL, whatever it imports
        let dispatcher = loader.resolve(dlls::OWN, "KiUserExceptionDispatcher", 0, None, &mut *fetch)?;
        // the program's thread local storage comes first, as on Windows
        let mut templates = Vec::new();
        start::tls_template(&mut templates, &mut image)?;
        let mut loaded = core::mem::take(&mut loader.images);
        for (base, dll) in &mut loaded {
            let slot = start::tls_template(&mut templates, dll)?;
            if let Some(i) = loader.index(*base) {
                (loader.modules[i].tls, loader.modules[i].pinned) = (slot, true);
            }
        }
        let mut code = core::mem::take(&mut loader.stubs.code);
        let entries = start::code(&mut code);
        self.copy_in(BASE + STUBS, &code, false, true)?;
        loader.placed = code.len();
        loader.stubs.code = code;
        for one in core::iter::once(&image).chain(loaded.iter().map(|l| &l.1)) {
            self.place_image(one)?;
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
        let tls_array = self.place_tls(&templates, start::TLS_AREA)?;
        let block = threads::Block { tls_array, stack_top: STACK_TOP, stack_low: STACK_TOP - STACK_SIZE };
        self.write_teb(TEB, block)?;
        self.copy_in(BASE + PEB + 8, &image.base.to_le_bytes(), true, false)?;
        // the process parameters, all zero: the C runtime reads their flags when it ends
        self.copy_in(BASE + PEB + 0x10, &((PEB + PARAMETERS) as u32).to_le_bytes(), true, false)?;
        let mut narrow: Vec<u8> = line.bytes().take(1000).collect();
        narrow.push(0);
        self.copy_in(BASE + LINE, &narrow, true, false)?;
        self.set_arguments(arguments, line)?;
        self.cmdline = BASE + LINE;
        self.windows = true;
        (self.brk, self.brk_limit) = (BASE + MAPPINGS, BASE + MAPPINGS);
        self.next_mapping = BASE + MAPPINGS;
        self.map_limit = BASE + STACK_TOP - STACK_SIZE - PAGE;
        self.gs_base = BASE + TEB;
        let (tls, thread_start, threads) = (templates, entries.thread, Vec::new());
        let callbacks = image.tls.map_or_else(Vec::new, |t| t.callbacks);
        let program = u64::from(image.entry);
        let image = image.base;
        let (ops, extra_tls, shared) = Default::default();
        self.win32 = Some(Win32 {
            image,
            callbacks,
            loader,
            ops,
            extra_tls,
            tls_taken: 0,
            tls,
            thread_start,
            dispatcher,
            threads,
            shared,
        });
        let descriptor = cpu::UserDesc { entry: u32::MAX, base: TEB as u32, limit: 0xFFF, flags: 0x41 };
        let tls = descriptor.descriptor().ok_or("no segment for the thread environment block")?;
        Ok(Start { entry: entries.main as u64, stack: stack - 4, tls, teb: BASE + TEB, program })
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

/// Functions that may wait: they run without the process's lock, or no other thread could end the wait.
const FREE: &[&str] = &[
    "Sleep",
    "SleepEx",
    "WaitForSingleObjectEx",
    "WaitForMultipleObjectsEx",
    "GetQueuedCompletionStatus",
    "GetQueuedCompletionStatusEx",
    "SwitchToThread",
    "EnterCriticalSection",
    "WaitForSingleObject",
    "WaitForMultipleObjects",
    "GetMessageW",
];

impl Process {
    /// The stub code asks for a list of calls (`notify.rs`).
    fn begin(&mut self, number: u32) -> u64 {
        let Some(w) = self.win32.as_mut() else { return 0 };
        match number {
            stubs::BEGIN_START => w.begin_start(),
            stubs::BEGIN_ATTACH => w.begin_thread(notify::THREAD_ATTACH),
            _ => w.begin_thread(notify::THREAD_DETACH),
        }
        .into()
    }
}

/// `int 0x80` from a 32 bit Windows program: a function of its stubs. None if the thread is not one of such a program.
/// Interrupts are off; true if the thread has ended.
pub(super) fn syscall(frame: &mut Frame) -> Option<bool> {
    let process = current().filter(|p| p.win32.is_some())?;
    // the process outlives this call: `run` waits for all its threads
    let own: &Own = unsafe { &*Arc::as_ptr(&process.own) };
    let number = frame.saved[14] as u32;
    let esp = frame.rsp as u32 as u64;
    cpu::sti();
    let waits = matches!(number, stubs::LOADER_LOCK | stubs::EXIT_CLAIM)
        || table::get(number).is_some_and(|f| FREE.contains(&f.name));
    if !waits {
        own.lock();
    }
    let outcome = match number {
        stubs::LOADER_LOCK => {
            process.lock_loader();
            Ok(0)
        }
        stubs::LOADER_UNLOCK => {
            process.unlock_loader(false);
            Ok(0)
        }
        stubs::THREAD_LEAVES => Ok(process.leaving()),
        stubs::PROC_LOCKED => Ok(process.procedure_locked(esp)),
        stubs::NEXT_CALL => process.next_call(esp),
        stubs::DROP_CALLS | stubs::DROP_LOCKED_CALLS => {
            let dropped = process.drop_calls();
            if number == stubs::DROP_LOCKED_CALLS {
                process.unlock_loader(false);
            }
            dropped
        }
        stubs::BEGIN_START | stubs::BEGIN_ATTACH | stubs::BEGIN_DETACH => Ok(process.begin(number)),
        // a thread that comes second is stopped on the way back
        stubs::EXIT_CLAIM => Ok(process.claim_exit(esp).unwrap_or(0)),
        stubs::THREAD_END => {
            let code = process.peek32(BASE + esp + 4);
            process.end_thread32(code);
            own.unlock();
            cpu::cli();
            task::exit_user();
            return Some(true);
        }
        _ => calls::call(process, number, esp),
    };
    Some(match outcome {
        Ok(result) => {
            if !waits {
                own.unlock();
            }
            cpu::cli();
            frame.saved[14] = result as u32 as u64;
            killed(frame)
        }
        Err(code) => {
            if waits {
                own.lock();
            }
            process.thread_exit(true, code);
            own.unlock();
            cpu::cli();
            task::exit_user();
            true
        }
    })
}
