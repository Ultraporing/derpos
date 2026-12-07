//! User mode: loads a static 64-bit ELF program into its own address space and
//! serves a first few system calls of the Linux x86-64 ABI.
//!
//! Files are handled whole: `open` reads the file into kernel memory, writing
//! collects it there and `close` stores it. The mounted volume belongs to the
//! thread waiting in `run`, which serves these requests.
//!
//! The kernel's identity map occupies the low addresses, so programs normally live
//! in a window high up and must be position independent. Programs linked at fixed
//! addresses (ELF type EXEC, most older Linux binaries) can run if they fit in
//! `mem::LOW_START..LOW_END`: the kernel keeps that RAM out of its heap, and the
//! program's private page tables map its pages there in place of the identity map.

#[path = "winapi.rs"]
mod winapi;

use crate::cpu::Frame;
use crate::mem::LOW_START;
use crate::sync::Lock;
use crate::{console, cpu, mem, println, procfs, task, text};
use alloc::alloc::{Layout, alloc_zeroed, dealloc};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};

const PAGE: u64 = 4096;
/// The user window: 1 GiB in PML4 slot 255.
const BASE: u64 = 0x7F80_0000_0000;
const END: u64 = BASE + (1 << 30);
const IMAGE: u64 = BASE + 0x40_0000;
const BRK_BASE: u64 = BASE + 0x0800_0000;
const BRK_LIMIT: u64 = 64 << 20;
const MAPPINGS: u64 = BASE + 0x1000_0000;
/// Where the dynamic linker lies, from the program's base (past the program's own 128 MiB at most).
const INTERPRETER: u64 = 0xA00_0000;
const STACK_TOP: u64 = END - PAGE;
const STACK_SIZE: u64 = 256 * 1024;
const PAGE_LIMIT: usize = 512 * 1024 * 1024 / 4096;

/// Files up to this size are held in memory while open (read whole, written back at close); bigger ones are
/// opened by range: every read and write goes to the volume at its offset, so there is no size limit.
const FILE_LIMIT: usize = 1 << 20;
const OPEN_LIMIT: usize = 64;
const PIPE_SIZE: usize = 64 * 1024;

/// What the program asks of the thread that owns the volume.
pub enum Request {
    Load(String),
    Store(String, Vec<u8>),
    /// A directory: the answer is made by `encode_listing`.
    List(String),
    /// Removes a file or an empty folder.
    Remove(String),
    Mkdir(String),
    Rename(String, String),
    /// The size of a file, 8 bytes little endian.
    Stat(String),
    /// `length` bytes at an offset (fewer at the end of the file).
    ReadAt(String, u64, usize),
    /// Writes into the file at an offset, which grows if needed.
    WriteAt(String, u64, Vec<u8>),
    /// Cuts the file or extends it with zeros.
    SetLen(String, u64),
}

/// Entries as kind ('d', 'f' or 'l'), size (8 bytes), name length (2) and name, one after the other.
pub fn encode_listing(entries: &[crate::fs::DirEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    for e in entries.iter().take(100_000) {
        out.push(match e.kind {
            crate::fs::Kind::Directory => b'd',
            crate::fs::Kind::Symlink(_) => b'l',
            crate::fs::Kind::File => b'f',
        });
        out.extend_from_slice(&e.size.to_le_bytes());
        let name = &e.name.as_bytes()[..e.name.len().min(255)];
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(name);
    }
    out
}

/// The loaded data (empty after storing) or an error.
pub type Response = Result<Vec<u8>, &'static str>;

/// A pipe: bytes written at one end are read at the other.
#[derive(Default)]
struct Pipe {
    bytes: Lock<alloc::collections::VecDeque<u8>>,
    readers: AtomicU32,
    writers: AtomicU32,
}

/// One end of a pipe. Copies (dup, fork) count, so the other end sees the last close.
struct PipeEnd {
    pipe: Arc<Pipe>,
    write: bool,
}

impl PipeEnd {
    fn new(pipe: &Arc<Pipe>, write: bool) -> PipeEnd {
        let count = if write { &pipe.writers } else { &pipe.readers };
        count.fetch_add(1, Ordering::AcqRel);
        PipeEnd { pipe: pipe.clone(), write }
    }
}

impl Clone for PipeEnd {
    fn clone(&self) -> PipeEnd {
        PipeEnd::new(&self.pipe, self.write)
    }
}

impl Drop for PipeEnd {
    fn drop(&mut self) {
        let count = if self.write { &self.pipe.writers } else { &self.pipe.readers };
        count.fetch_sub(1, Ordering::AcqRel);
        task::wake(key(&*self.pipe)); // the other end sees the close
    }
}

#[derive(Clone)]
struct OpenFile {
    pipe: Option<PipeEnd>,
    path: String,
    data: Vec<u8>,
    at: usize,
    writing: bool,
    dir: bool,           // `data` is a listing, read with getdents
    ranged: Option<u64>, // a big file, not held in memory: its size; reads and writes go to the volume
}

impl OpenFile {
    fn len(&self) -> u64 {
        self.ranged.unwrap_or(self.data.len() as u64)
    }
}

const PRESENT: u64 = 1;
const WRITABLE: u64 = 2;
const USER: u64 = 4;
const NO_EXECUTE: u64 = 1 << 63;
const HUGE: u64 = 0x80;
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;

pub struct Process {
    root: u64,
    low: bool,       // the first GiB of its page tables is private (see mem::LOW_START)
    pages: Vec<u64>, // everything allocated for it
    next_mapping: u64,
    brk: u64,
    gs_base: u64,           // a Windows program's TEB
    windows: bool,          // a Windows program: its system calls are Win32 stubs (winapi.rs)
    win_error: u32,         // GetLastError
    cmdline: u64,           // GetCommandLineA
    win_names: Vec<String>, // imports that are not implemented
    winx: winapi::State,
    aux: [u64; 5], // for the start-up code: program headers, their size, count, entry point, interpreter base
    id: u32,
    output_terminal: u8,          // the desktop terminal that gets what it prints
    files: Vec<Option<OpenFile>>, // descriptor 3 is the first
    stdio: [Option<OpenFile>; 3], // 0, 1, 2 when redirected (dup2); else the terminal
    shared: Arc<Shared>,
    own: Arc<Own>,
    handlers: [SigAction; 65], // by signal number
}

/// What both threads use. Kept apart from `Process`, which the program's thread
/// borrows exclusively while it handles a system call.
#[derive(Default)]
struct Shared {
    kill: AtomicBool,
    request: Lock<Option<Request>>,
    response: Lock<Option<Response>>,
    input: Lock<Vec<u8>>, // finished lines the program has not read yet
    input_end: AtomicBool,
    asking: AtomicBool,                // one request at a time, from any process
    family: Lock<Vec<Child>>,          // everything started with fork
    table: Lock<Vec<(u32, Arc<Own>)>>, // every process by id, for kill
}

/// What belongs to one process (the first and the ones made by fork).
#[derive(Default)]
struct Own {
    exit_code: AtomicI32,
    busy: AtomicBool,    // the process is inside a system call: one thread at a time
    exiting: AtomicBool, // the whole process is ending
    live: AtomicU32,     // threads that have not ended
    pending: AtomicU64,  // signals sent, not yet delivered (bit n-1 is signal n)
    blocked: AtomicU64,
    threads: Lock<Vec<task::Handle>>, // all but the first
}

/// What `rt_sigaction` sets: the layout of the kernel's struct sigaction.
#[derive(Clone, Copy, Default)]
struct SigAction {
    handler: u64, // 0 default, 1 ignore, else the function
    flags: u64,
    restorer: u64,
    mask: u64,
}

const SA_NODEFER: u64 = 0x4000_0000;
const SA_RESETHAND: u64 = 0x8000_0000;
/// Signals that cannot be caught, blocked or ignored: SIGKILL and SIGSTOP.
const UNCATCHABLE: u64 = 1 << 8 | 1 << 18;
/// Words of a saved context on the user stack: 15 registers, rip, rsp, rflags, old mask.
const CONTEXT_WORDS: u64 = 19;

/// The address of something, as the key threads wait and wake each other by.
fn key<T>(x: &T) -> usize {
    x as *const T as usize
}

/// A process made by fork. The box keeps its memory alive until `run` is over.
struct Child {
    id: u32,
    parent: u32,
    own: Arc<Own>,
    handle: task::Handle,
    reaped: bool,
    #[allow(dead_code)]
    process: Box<Process>,
}

impl Own {
    fn lock(&self) {
        while self.busy.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            task::yield_now();
        }
    }

    fn unlock(&self) {
        self.busy.store(false, Ordering::Release);
    }
}

/// Threads waiting in `futex`.
struct Waiter {
    process: u32,
    address: u64,
    ticket: u64,
    woken: bool,
}

static FUTEX: Lock<Vec<Waiter>> = Lock::new(Vec::new());
const EAGAIN: i64 = -11;
const ECHILD: i64 = -10;
const EPIPE: i64 = -32;
const ESRCH: i64 = -3;
const ENOEXEC: i64 = -8;
const EINTR: i64 = -4;
const ETIMEDOUT: i64 = -110;
const THREAD_LIMIT: u32 = 64;

fn page_layout() -> Layout {
    Layout::from_size_align(PAGE as usize, PAGE as usize).unwrap()
}

impl Process {
    fn new() -> Result<Box<Process>, &'static str> {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let mut p = Box::new(Process {
            root: 0,
            low: false,
            pages: Vec::new(),
            next_mapping: MAPPINGS,
            brk: BRK_BASE,
            gs_base: 0,
            windows: false,
            win_error: 0,
            cmdline: 0,
            win_names: Vec::new(),
            winx: winapi::State::default(),
            aux: [0; 5],
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            output_terminal: console::NO_TERMINAL,
            files: Vec::new(),
            stdio: [None, None, None],
            shared: Arc::default(),
            own: Arc::default(),
            handlers: [SigAction::default(); 65],
        });
        p.root = p.page()?;
        // share the kernel's mappings; without the user bit they stay private
        unsafe {
            core::ptr::copy_nonoverlapping(task::kernel_root() as *const u64, p.root as *mut u64, 512);
            if *(p.root as *const u64).add((BASE >> 39) as usize) != 0 {
                return Err("the user window is in use by the kernel");
            }
        }
        Ok(p)
    }

    fn page(&mut self) -> Result<u64, &'static str> {
        if self.pages.len() >= PAGE_LIMIT {
            return Err("program uses too much memory");
        }
        let page = unsafe { alloc_zeroed(page_layout()) } as u64;
        if page == 0 {
            return Err("out of memory");
        }
        self.pages.push(page);
        Ok(page)
    }

    /// The page table entry for `address`; `None` if there is no table and
    /// `create` is off.
    fn entry(&mut self, address: u64, create: bool) -> Result<Option<*mut u64>, &'static str> {
        let mut table = self.root;
        for shift in [39, 30, 21] {
            let entry = unsafe { (table as *mut u64).add((address >> shift & 511) as usize) };
            unsafe {
                if *entry & PRESENT == 0 {
                    if !create {
                        return Ok(None);
                    }
                    *entry = self.page()? | PRESENT | WRITABLE | USER;
                }
                if shift < 39 && *entry & HUGE != 0 {
                    // the kernel's 2 MiB identity pages: only the first GiB of a program that
                    // is not position independent gets its own page tables instead
                    if !create || !self.low || !(LOW_START..mem::low_end()).contains(&address) || shift != 21 {
                        return Ok(None);
                    }
                    *entry = self.page()? | PRESENT | WRITABLE | USER;
                }
                table = *entry & ADDRESS;
            }
        }
        Ok(Some(unsafe { (table as *mut u64).add((address >> 12 & 511) as usize) }))
    }

    /// Makes the page at `address` usable and returns its physical address.
    /// Permissions of an already mapped page are widened.
    fn user_address(&self, address: u64) -> bool {
        (BASE..END).contains(&address) || (self.low && (LOW_START..mem::low_end()).contains(&address))
    }

    /// Private page tables for the first GiB, where programs that are not position independent live.
    fn prepare_low(&mut self) -> Result<(), &'static str> {
        if self.low {
            return Ok(());
        }
        if !mem::low_reserved() {
            return Err("the memory for programs that are not position independent is in use by the firmware");
        }
        unsafe {
            let pml4 = self.root as *mut u64;
            let old_pdpt = *pml4 & ADDRESS;
            if *pml4 & PRESENT == 0 || *(old_pdpt as *const u64) & HUGE != 0 {
                return Err("unexpected kernel page tables");
            }
            let pdpt = self.page()?;
            core::ptr::copy_nonoverlapping(old_pdpt as *const u64, pdpt as *mut u64, 512);
            let old_pd = *(pdpt as *const u64) & ADDRESS;
            let pd = self.page()?;
            core::ptr::copy_nonoverlapping(old_pd as *const u64, pd as *mut u64, 512);
            *(pdpt as *mut u64) = pd | PRESENT | WRITABLE | USER;
            *pml4 = pdpt | PRESENT | WRITABLE | USER;
        }
        self.low = true;
        Ok(())
    }

    fn map(&mut self, address: u64, writable: bool, executable: bool) -> Result<u64, &'static str> {
        if !self.user_address(address) {
            return Err("address outside the user window");
        }
        let entry = self.entry(address, true)?.ok_or("no page table")?;
        unsafe {
            if *entry & PRESENT == 0 {
                *entry = self.page()? | PRESENT | USER | NO_EXECUTE;
            }
            if writable {
                *entry |= WRITABLE;
            }
            if executable {
                *entry &= !NO_EXECUTE;
            }
            Ok(*entry & ADDRESS)
        }
    }

    /// The physical address of a byte the program may read (and write).
    fn translate(&mut self, address: u64, write: bool) -> Option<u64> {
        if !self.user_address(address) {
            return None;
        }
        let entry = unsafe { *self.entry(address, false).ok()?? };
        let needed = PRESENT | USER | if write { WRITABLE } else { 0 };
        (entry & needed == needed).then_some((entry & ADDRESS) + address % PAGE)
    }

    /// Is every byte of the range accessible to the program?
    fn accessible(&mut self, address: u64, length: u64, write: bool) -> bool {
        let Some(end) = address.checked_add(length) else { return false };
        if !(address >= BASE && end <= END || self.low && address >= LOW_START && end <= mem::low_end()) {
            return false;
        }
        let mut page = address & !(PAGE - 1);
        while page < end {
            if self.translate(page, write).is_none() {
                return false;
            }
            page += PAGE;
        }
        true
    }

    /// Copies into the (not necessarily active) address space, mapping pages.
    fn copy_in(&mut self, mut address: u64, mut data: &[u8], write: bool, execute: bool) -> Result<(), &'static str> {
        while !data.is_empty() {
            let offset = address % PAGE;
            let length = data.len().min((PAGE - offset) as usize);
            let physical = self.map(address - offset, write, execute)?;
            unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), (physical + offset) as *mut u8, length) }
            address += length as u64;
            data = &data[length..];
        }
        Ok(())
    }

    /// An aligned word of the loaded image.
    fn read_word(&mut self, address: u64) -> Result<u64, &'static str> {
        let physical = self.translate(address, false).filter(|_| address % 8 == 0).ok_or("damaged ELF file")?;
        Ok(unsafe { *(physical as *const u64) })
    }

    /// Loads the segments of a position independent ELF64 program and returns
    /// its entry point. The file is untrusted.
    fn load(&mut self, file: &[u8], fetch: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Result<u64, &'static str> {
        const BAD: &str = "damaged ELF file";
        if file.starts_with(b"MZ") {
            return self.load_pe(file, &mut Some(fetch));
        }
        let bytes = |at: u64, n: u64| -> Result<&[u8], &'static str> {
            let end = at.checked_add(n).ok_or(BAD)?;
            file.get(usize::try_from(at).map_err(|_| BAD)?..usize::try_from(end).map_err(|_| BAD)?).ok_or(BAD)
        };
        let number = |at: u64, n: u64| -> Result<u64, &'static str> {
            Ok(bytes(at, n)?.iter().rev().fold(0, |value, &b| value << 8 | b as u64))
        };
        if bytes(0, 6)? != b"\x7fELF\x02\x01" || number(18, 2)? != 0x3E {
            return Err("not a 64-bit x86 ELF program");
        }
        let fixed = match number(16, 2)? {
            3 => false,
            2 => true,
            _ => return Err("not an executable ELF program"),
        };
        if fixed {
            self.prepare_low()?;
        }
        let image = if fixed { 0 } else { IMAGE }; // where address 0 of the program lies
        let (headers, size, count) = (number(32, 8)?, number(54, 2)?, number(56, 2)?);
        let (mut dynamic, mut loaded, mut interpreter) = (None, false, None);
        for i in 0..count.min(64) {
            let h = headers.checked_add(i * size).filter(|&h| h < 1 << 32).ok_or(BAD)?;
            let (kind, flags) = (number(h, 4)?, number(h + 4, 4)?);
            let (offset, address) = (number(h + 8, 8)?, number(h + 16, 8)?);
            let (in_file, in_memory) = (number(h + 32, 8)?, number(h + 40, 8)?);
            match kind {
                3 => {
                    let name = bytes(offset, in_file.min(256))?;
                    let name = name.split(|&b| b == 0).next().unwrap_or(&[]);
                    interpreter = Some(String::from_utf8(name.to_vec()).map_err(|_| BAD)?);
                }
                2 => dynamic = Some((offset, in_file)),
                1 => {
                    if in_file > in_memory || in_memory > 1 << 26 || (!fixed && address > 1 << 27) {
                        return Err(BAD);
                    }
                    if fixed
                        && !(address >= LOW_START
                            && address.checked_add(in_memory).is_some_and(|e| e <= mem::low_end()))
                    {
                        return Err("the program is linked outside the addresses the range kept free (see memmap)");
                    }
                    let (write, execute) = (flags & 2 != 0, flags & 1 != 0);
                    let start = image + address;
                    let mut page = start & !(PAGE - 1);
                    while page < start + in_memory {
                        self.map(page, write, execute)?;
                        page += PAGE;
                    }
                    self.copy_in(start, bytes(offset, in_file)?, write, execute)?;
                    if (offset..offset + in_file).contains(&headers) {
                        self.aux[0] = start + (headers - offset); // the headers are part of this segment
                    }
                    loaded = true;
                }
                _ => {}
            }
        }
        if !loaded {
            return Err(BAD);
        }
        // R_X86_64_RELATIVE relocations (a fixed program has none to apply)
        if let Some((offset, length)) = dynamic.filter(|_| !fixed && interpreter.is_none()) {
            let (mut table, mut total) = (0, 0);
            for i in 0..(length / 16).min(256) {
                let at = offset.checked_add(i * 16).filter(|&a| a < 1 << 32).ok_or(BAD)?;
                match number(at, 8)? {
                    0 => break,
                    7 => table = number(at + 8, 8)?,
                    8 => total = number(at + 8, 8)?,
                    _ => {}
                }
            }
            if table > 1 << 27 || total > 1 << 24 {
                return Err(BAD);
            }
            // the table lies in a loaded segment: read it from memory
            for i in 0..total / 24 {
                let at = IMAGE + table + i * 24;
                match self.read_word(at + 8)? & 0xFFFF_FFFF {
                    0 => {}
                    8 => {
                        let target = IMAGE.checked_add(self.read_word(at)?).ok_or(BAD)?;
                        let value = IMAGE.wrapping_add(self.read_word(at + 16)?);
                        let physical = self.translate(target, false).filter(|_| target % 8 == 0).ok_or(BAD)?;
                        unsafe { *(physical as *mut u64) = value }
                    }
                    _ => return Err("unsupported relocation"),
                }
            }
        }
        let entry = image
            .checked_add(number(24, 8)?)
            .filter(|&e| e < MAPPINGS && (!fixed || (LOW_START..mem::low_end()).contains(&e)))
            .ok_or(BAD)?;
        self.aux[1..4].copy_from_slice(&[size, count, entry]);
        let Some(name) = interpreter else { return Ok(entry) };
        // a dynamically linked program: the interpreter (ld.so) relocates it and loads its libraries
        let base = image + INTERPRETER;
        let name_only = name.rsplit('/').next().unwrap_or(&name);
        let file = fetch(&name)
            .or_else(|| fetch(name_only))
            .ok_or("the program's interpreter (dynamic linker) was not found")?;
        self.aux[4] = base;
        self.map_interpreter(&file, base)
    }

    /// Maps a shared object (the dynamic linker) at `base`; returns its entry point.
    fn map_interpreter(&mut self, file: &[u8], base: u64) -> Result<u64, &'static str> {
        const BAD: &str = "damaged interpreter";
        let word = |at: usize, n: usize| -> Result<u64, &'static str> {
            let b = file.get(at..at + n).ok_or(BAD)?;
            Ok(b.iter().rev().fold(0, |v, &x| v << 8 | x as u64))
        };
        if file.get(..6) != Some(b"ELF") || word(18, 2)? != 0x3E || word(16, 2)? != 3 {
            return Err("the interpreter is not a 64-bit x86 shared object");
        }
        let (headers, size, count) = (word(32, 8)? as usize, word(54, 2)? as usize, word(56, 2)? as usize);
        for i in 0..count.min(64) {
            let h = headers + i * size;
            if word(h, 4)? != 1 {
                continue;
            }
            let (flags, offset, address) = (word(h + 4, 4)?, word(h + 8, 8)? as usize, word(h + 16, 8)?);
            let (in_file, in_memory) = (word(h + 32, 8)? as usize, word(h + 40, 8)?);
            if in_file as u64 > in_memory || in_memory > 1 << 26 || address > 1 << 26 {
                return Err(BAD);
            }
            let (write, execute) = (flags & 2 != 0, flags & 1 != 0);
            let start = base + address;
            let mut page = start & !(PAGE - 1);
            while page < start + in_memory {
                self.map(page, write, execute)?;
                page += PAGE;
            }
            self.copy_in(start, file.get(offset..offset + in_file).ok_or(BAD)?, write, execute)?;
        }
        let entry = base + word(24, 8)?;
        if entry >= MAPPINGS {
            return Err(BAD);
        }
        Ok(entry)
    }

    /// Hands a request to the thread in `run` and waits for the answer.
    fn ask(&mut self, request: Request) -> Response {
        while self.shared.asking.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            task::wait(key(&self.shared.asking), 1);
        }
        *self.shared.request.lock() = Some(request);
        task::wake(key(&self.shared.request));
        let response = loop {
            if let Some(response) = self.shared.response.lock().take() {
                break response;
            }
            task::wait(key(&self.shared.response), 1);
        };
        self.shared.asking.store(false, Ordering::Release);
        task::wake(key(&self.shared.asking));
        response
    }

    /// A NUL terminated UTF-8 path from user memory.
    fn path(&mut self, address: u64) -> Option<String> {
        let mut bytes = Vec::new();
        for i in 0..1024 {
            let physical = self.translate(address.checked_add(i)?, false)?;
            match unsafe { *(physical as *const u8) } {
                0 => return String::from_utf8(bytes).ok(),
                b => bytes.push(b),
            }
        }
        None
    }

    fn open(&mut self, path: u64, flags: u64) -> i64 {
        let Some(path) = self.path(path) else { return EFAULT };
        self.open_named(path, flags)
    }

    fn open_named(&mut self, path: String, flags: u64) -> i64 {
        let free = self.files.iter().position(Option::is_none).unwrap_or(self.files.len());
        if free >= OPEN_LIMIT {
            return EMFILE;
        }
        if flags & 0o200000 != 0 {
            // O_DIRECTORY: the listing, with . and .. first
            if flags & 3 != 0 {
                return EINVAL;
            }
            let Ok(listing) = procfs::list(&path).map_or_else(|| self.list(&path), Ok) else { return ENOENT };
            let mut data = Vec::new();
            for dot in ["..", "."] {
                data.extend_from_slice(&[b'd', 0, 0, 0, 0, 0, 0, 0, 0, dot.len() as u8, 0]);
                data.extend_from_slice(dot.as_bytes());
            }
            for (name, kind, size) in &listing {
                data.push(*kind);
                data.extend_from_slice(&size.to_le_bytes());
                data.extend_from_slice(&(name.len() as u16).to_le_bytes());
                data.extend_from_slice(name.as_bytes());
            }
            let file = Some(OpenFile { pipe: None, path, data, at: 0, writing: false, dir: true, ranged: None });
            return self.add_file(file, free);
        }
        // reading, or writing a whole file (O_WRONLY, with O_CREAT, O_EXCL, O_TRUNC, O_APPEND)
        let writing = match flags & 3 {
            0 => false,
            1 | 2 => true,
            _ => return EINVAL,
        };
        // a file bigger than FILE_LIMIT that is not cut to zero stays on the volume
        if flags & 0x200 == 0 && procfs::file(&path).is_none() {
            if let Ok(size) =
                self.ask(Request::Stat(path.clone())).map(|b| u64::from_le_bytes(b.try_into().unwrap_or([0; 8])))
            {
                if size > FILE_LIMIT as u64 {
                    let at = if writing && flags & 0x400 != 0 { size as usize } else { 0 };
                    if writing && flags & 0xC0 == 0xC0 {
                        return EEXIST;
                    }
                    return self.add_file(
                        Some(OpenFile {
                            pipe: None,
                            path,
                            data: Vec::new(),
                            at,
                            writing,
                            dir: false,
                            ranged: Some(size),
                        }),
                        free,
                    );
                }
            }
        }
        let data = if writing {
            let existing = if flags & 0x200 != 0 && flags & 0x80 == 0 {
                Some(Vec::new())
            } else {
                self.ask(Request::Load(path.clone())).ok()
            };
            match existing {
                Some(_) if flags & 0xC0 == 0xC0 => return EEXIST,
                Some(data) if data.len() <= FILE_LIMIT => {
                    if flags & 0x200 != 0 {
                        Vec::new()
                    } else {
                        data
                    }
                }
                Some(_) => return EFBIG,
                None if flags & 0x40 != 0 => Vec::new(),
                None => return ENOENT,
            }
        } else if let Some(data) = procfs::file(&path) {
            data
        } else {
            match self.ask(Request::Load(path.clone())) {
                Ok(data) if data.len() <= FILE_LIMIT => data,
                Ok(_) => return EFBIG,
                Err("not found") => return ENOENT,
                Err(_) => return EIO,
            }
        };
        let at = if writing && flags & 0x400 != 0 { data.len() } else { 0 };
        self.add_file(Some(OpenFile { pipe: None, path, data, at, writing, dir: false, ranged: None }), free)
    }

    fn add_file(&mut self, file: Option<OpenFile>, free: usize) -> i64 {
        if free == self.files.len() {
            self.files.push(file);
        } else {
            self.files[free] = file;
        }
        free as i64 + 3
    }

    /// A directory's entries: (name, kind, size). Err is a system call error number.
    fn list(&mut self, path: &str) -> Result<Vec<(String, u8, u64)>, i64> {
        let data = match self.ask(Request::List(path.into())) {
            Ok(data) => data,
            Err("not found") => return Err(ENOENT),
            Err(_) => return Err(EIO),
        };
        let (mut entries, mut at) = (Vec::new(), 0);
        while at + 11 <= data.len() {
            let length = u16::from_le_bytes([data[at + 9], data[at + 10]]) as usize;
            let name = data.get(at + 11..at + 11 + length).ok_or(EIO)?;
            entries.push((
                String::from_utf8_lossy(name).into_owned(),
                data[at],
                u64::from_le_bytes(data[at + 1..at + 9].try_into().unwrap()),
            ));
            at += 11 + length;
        }
        Ok(entries)
    }

    /// What `path` is, by looking in its directory: (kind, size).
    fn lookup(&mut self, path: &str) -> Result<(u8, u64), i64> {
        if path.trim_end_matches('/') == "/proc" {
            return Ok((b'd', 0));
        }
        if let Some(data) = procfs::file(path) {
            return Ok((b'f', data.len() as u64));
        }
        let trimmed = path.trim_end_matches('/');
        let (parent, name) = match trimmed.rsplit_once('/') {
            Some(("", name)) => ("/", name),
            Some(split) => split,
            None => (".", trimmed),
        };
        if name.is_empty() || name == "." || name == ".." {
            return self.list(if name == ".." { path } else { parent }).map(|_| (b'd', 0));
        }
        let entries = self.list(parent)?;
        // exact match first; the Windows filesystems ignore case, so DerpOS does too if nothing else fits
        let found = entries
            .iter()
            .position(|e| e.0 == name)
            .or_else(|| entries.iter().position(|e| e.0.eq_ignore_ascii_case(name)));
        found.map(|i| (entries[i].1, entries[i].2)).ok_or(ENOENT)
    }

    /// `getdents64`: whole entries that fit, as Linux lays them out.
    fn getdents(&mut self, descriptor: u64, address: u64, length: u64) -> i64 {
        let length = length.min(1 << 16) as usize;
        if !self.accessible(address, length as u64, true) {
            return EFAULT;
        }
        let Some(file) = self.file(descriptor).filter(|f| f.dir) else { return EBADF };
        let mut out: Vec<u8> = Vec::new();
        while file.at + 11 <= file.data.len() {
            let name_length = u16::from_le_bytes([file.data[file.at + 9], file.data[file.at + 10]]) as usize;
            let name = &file.data[file.at + 11..file.at + 11 + name_length];
            let record = (19 + name_length + 1).div_ceil(8) * 8;
            if out.len() + record > length {
                if out.is_empty() {
                    return EINVAL;
                }
                break;
            }
            let start = out.len();
            out.resize(start + record, 0);
            out[start..start + 8].copy_from_slice(&(file.at as u64 + 2).to_le_bytes()); // inode: any number
            out[start + 8..start + 16].copy_from_slice(&((file.at + 11 + name_length) as u64).to_le_bytes());
            out[start + 16..start + 18].copy_from_slice(&(record as u16).to_le_bytes());
            out[start + 18] = match file.data[file.at] {
                b'd' => 4,
                b'l' => 10,
                _ => 8,
            };
            out[start + 19..start + 19 + name_length].copy_from_slice(name);
            file.at += 11 + name_length;
        }
        unsafe { core::ptr::copy_nonoverlapping(out.as_ptr(), address as *mut u8, out.len()) }
        out.len() as i64
    }

    /// stat, lstat and newfstatat with a path.
    /// `follow`: stat, not lstat: a symbolic link shows what it points to.
    fn stat_path(&mut self, path: u64, address: u64, follow: bool) -> i64 {
        let Some(path) = self.path(path) else { return EFAULT };
        let mut found = self.lookup(&path);
        if follow && matches!(found, Ok((b'l', _))) {
            // a folder if it can be listed, else a file of the size it has when read
            found = if self.list(&path).is_ok() {
                Ok((b'd', 0))
            } else {
                match self.ask(Request::Load(path.clone())) {
                    Ok(data) => Ok((b'f', data.len() as u64)),
                    Err("not found") => Err(ENOENT),
                    Err(_) => Err(EIO),
                }
            };
        }
        match found {
            Ok((kind, size)) => self.fill_stat(
                address,
                if kind == b'd' {
                    0o040755
                } else if kind == b'l' {
                    0o120777
                } else {
                    0o100755
                },
                size,
            ),
            Err(e) => e,
        }
    }

    fn file(&mut self, descriptor: u64) -> Option<&mut OpenFile> {
        if descriptor < 3 {
            return self.stdio.get_mut(descriptor as usize)?.as_mut();
        }
        self.files.get_mut(usize::try_from(descriptor.checked_sub(3)?).ok()?)?.as_mut()
    }

    /// Standard input: waits for a line typed in the terminal.
    /// Must a waiting system call give up: the program is being killed or ended, or a signal is waiting.
    fn interrupted(&self) -> bool {
        self.shared.kill.load(Ordering::Acquire)
            || self.own.exiting.load(Ordering::Acquire)
            || self.own.pending.load(Ordering::Acquire) & !self.own.blocked.load(Ordering::Acquire) != 0
    }

    /// rt_sigaction.
    fn sigaction(&mut self, signal: u64, new: u64, old: u64) -> i64 {
        if !(1..=64).contains(&signal) || (new != 0 && UNCATCHABLE >> (signal - 1) & 1 != 0) {
            return EINVAL;
        }
        let current = self.handlers[signal as usize];
        if old != 0 {
            if !self.accessible(old, 32, true) {
                return EFAULT;
            }
            unsafe { (old as *mut SigAction).write_unaligned(current) }
        }
        if new != 0 {
            if !self.accessible(new, 32, false) {
                return EFAULT;
            }
            self.handlers[signal as usize] = unsafe { (new as *const SigAction).read_unaligned() };
        }
        0
    }

    /// rt_sigprocmask: how 0 blocks, 1 unblocks, 2 sets.
    fn sigprocmask(&mut self, how: u64, set: u64, old: u64) -> i64 {
        let blocked = self.own.blocked.load(Ordering::Acquire);
        if old != 0 {
            if !self.accessible(old, 8, true) {
                return EFAULT;
            }
            unsafe { (old as *mut u64).write_unaligned(blocked) }
        }
        if set != 0 {
            if !self.accessible(set, 8, false) {
                return EFAULT;
            }
            let set = unsafe { (set as *const u64).read_unaligned() } & !UNCATCHABLE;
            let new = match how {
                0 => blocked | set,
                1 => blocked & !set,
                2 => set,
                _ => return EINVAL,
            };
            self.own.blocked.store(new, Ordering::Release);
        }
        0
    }

    /// kill, tkill and tgkill: the signal is queued for the process.
    fn send_signal(&self, pid: i64, signal: u64) -> i64 {
        if signal > 64 {
            return EINVAL;
        }
        let target = if pid <= 0 || pid as u32 == self.id {
            Some(self.own.clone())
        } else {
            self.shared.table.lock().iter().find(|(id, _)| *id == pid as u32).map(|(_, own)| own.clone())
        };
        match target {
            Some(own) if own.live.load(Ordering::Acquire) != 0 => {
                if signal != 0 {
                    own.pending.fetch_or(1 << (signal - 1), Ordering::AcqRel);
                }
                0
            }
            _ => ESRCH,
        }
    }

    /// rt_sigreturn: back to what the signal interrupted. Returns the old rax.
    fn sigreturn(&mut self, frame: &mut Frame) -> i64 {
        let at = frame.rsp;
        if !self.accessible(at, CONTEXT_WORDS * 8, false) {
            end(139);
            return 0;
        }
        let words: [u64; CONTEXT_WORDS as usize] =
            unsafe { (at as *const [u64; CONTEXT_WORDS as usize]).read_unaligned() };
        frame.saved.copy_from_slice(&words[..15]);
        frame.rip = words[15];
        frame.rsp = words[16];
        frame.rflags = words[17] & 0xCD5 | 0x202; // only the flags a program owns
        self.own.blocked.store(words[18] & !UNCATCHABLE, Ordering::Release);
        words[0..15][14] as i64
    }

    /// Lets the other threads of the program run for a moment.
    fn sleep_unlocked(&self, key: usize) {
        self.own.unlock();
        task::wait(key, 1);
        self.own.lock();
    }

    /// Wakes up to `count` threads waiting at `address`.
    fn futex_wake(&self, address: u64, count: u64) -> i64 {
        let mut woken = 0;
        for waiter in FUTEX.lock().iter_mut().filter(|w| w.process == self.id && w.address == address && !w.woken) {
            if woken >= count {
                break;
            }
            waiter.woken = true;
            woken += 1;
        }
        if woken > 0 {
            task::wake(address as usize);
        }
        woken as i64
    }

    /// futex wait: sleeps while the word at `address` still has the value `expected`.
    /// `timeout` is a user pointer to a timespec or 0; `absolute` says what it means.
    fn futex_wait(&mut self, address: u64, expected: u64, timeout: u64, absolute: bool, realtime: bool) -> i64 {
        if address % 4 != 0 || !self.accessible(address, 4, false) {
            return EFAULT;
        }
        if unsafe { (address as *const u32).read_volatile() } != expected as u32 {
            return EAGAIN;
        }
        let mut deadline = None;
        if timeout != 0 {
            if !self.accessible(timeout, 16, false) {
                return EFAULT;
            }
            let [seconds, nanoseconds] = unsafe { (timeout as *const [u64; 2]).read_unaligned() };
            let ticks = seconds.min(1 << 30).saturating_mul(cpu::TIMER_HZ)
                + nanoseconds.min(999_999_999) / (1_000_000_000 / cpu::TIMER_HZ);
            deadline = Some(if !absolute {
                cpu::ticks() + ticks
            } else if realtime {
                cpu::ticks() + ticks.saturating_sub(crate::clock::unix_time().saturating_mul(cpu::TIMER_HZ))
            } else {
                ticks
            });
        }
        self.futex_wait_until(address, expected, deadline)
    }

    /// The waiting of `futex_wait`; `deadline` is a time in ticks.
    fn futex_wait_until(&mut self, address: u64, expected: u64, deadline: Option<u64>) -> i64 {
        if address % 4 != 0 || !self.accessible(address, 4, false) {
            return EFAULT;
        }
        if unsafe { (address as *const u32).read_volatile() } != expected as u32 {
            return EAGAIN;
        }
        static TICKET: AtomicU32 = AtomicU32::new(1);
        let ticket = TICKET.fetch_add(1, Ordering::Relaxed) as u64;
        FUTEX.lock().push(Waiter { process: self.id, address, ticket, woken: false });
        let mut spins = 0;
        let result = loop {
            if spins < 50 {
                spins += 1;
                task::yield_now();
            } else {
                task::wait(address as usize, 1);
            }
            if FUTEX.lock().iter().any(|w| w.ticket == ticket && w.woken) {
                break 0;
            }
            if self.interrupted() {
                break EINTR;
            }
            if deadline.is_some_and(|d| cpu::ticks() >= d) {
                break ETIMEDOUT;
            }
        };
        FUTEX.lock().retain(|w| w.ticket != ticket);
        result
    }

    /// The running thread ends. The last one decides the exit code; exit_group ends all.
    fn thread_exit(&mut self, group: bool, code: i32) {
        let last = self.own.live.fetch_sub(1, Ordering::AcqRel) == 1;
        if last {
            crate::gui::native::close_all(self.id as u32);
            // the other end of a pipe must see the close
            self.files.clear();
            self.stdio = [None, None, None];
        }
        if group || (last && !self.own.exiting.load(Ordering::Acquire)) {
            self.own.exit_code.store(code, Ordering::Release);
        }
        if group {
            self.own.exiting.store(true, Ordering::Release);
        }
        if last {
            task::wake(key(&self.shared.family)); // wait4
        }
        // a thread that waits for this one (pthread_join) listens here
        let address = task::clear_tid();
        if address != 0 && self.accessible(address, 4, true) {
            unsafe { (address as *mut u32).write_volatile(0) }
            self.futex_wake(address, u64::MAX);
        }
    }

    /// clone for a new thread of this program.
    fn spawn_thread(
        &mut self,
        frame: &Frame,
        flags: u64,
        stack: u64,
        parent_tid: u64,
        child_tid: u64,
        tls: u64,
    ) -> i64 {
        const NEEDED: u64 = 0x100 | 0x10000; // CLONE_VM | CLONE_THREAD: no fork yet
        if flags & NEEDED != NEEDED {
            return ENOSYS;
        }
        if !(BASE..END).contains(&stack) {
            return EINVAL;
        }
        if self.own.live.load(Ordering::Acquire) >= THREAD_LIMIT {
            return EAGAIN;
        }
        let tls = if flags & 0x80000 != 0 { tls } else { task::fs_base() };
        let clear = if flags & 0x200000 != 0 { child_tid } else { 0 };
        let pointer = self as *mut Process as usize;
        let (handle, tid) = task::spawn_thread(frame.thread_copy(stack), self.root, pointer, tls, clear);
        self.own.live.fetch_add(1, Ordering::AcqRel);
        self.own.threads.lock().push(handle);
        for (flag, address) in [(0x100000, parent_tid), (0x1000000, child_tid)] {
            if flags & flag != 0 && address % 4 == 0 && self.accessible(address, 4, true) {
                unsafe { (address as *mut u32).write_volatile(tid) }
            }
        }
        tid as i64
    }

    /// Copies every page of the user window into `child`.
    fn copy_memory(&mut self, child: &mut Process) -> Result<(), &'static str> {
        let pdpt = unsafe { *(self.root as *const u64).add((BASE >> 39 & 511) as usize) };
        if pdpt & PRESENT == 0 {
            return Ok(());
        }
        let level = |table: u64, i: usize| unsafe { *(table as *const u64).add(i) };
        if self.low {
            // the private first GiB: only the 2 MiB slots of the fixed range hold program pages
            child.prepare_low()?;
            let pd = level(level(self.root, 0) & ADDRESS, 0) & ADDRESS;
            for j in (LOW_START >> 21) as usize..(mem::low_end() >> 21) as usize {
                let entry = level(pd, j);
                if entry & PRESENT == 0 || entry & HUGE != 0 {
                    continue;
                }
                for k in 0..512 {
                    let pte = level(entry & ADDRESS, k);
                    if pte & PRESENT != 0 {
                        let address = (j as u64) << 21 | (k as u64) << 12;
                        let to = child.map(address, pte & WRITABLE != 0, pte & NO_EXECUTE == 0)?;
                        unsafe {
                            core::ptr::copy_nonoverlapping((pte & ADDRESS) as *const u8, to as *mut u8, PAGE as usize)
                        }
                    }
                }
            }
        }
        for i in 0..512 {
            let pd = level(pdpt & ADDRESS, i);
            for j in (0..512).filter(|_| pd & PRESENT != 0) {
                let pt = level(pd & ADDRESS, j);
                for k in (0..512).filter(|_| pt & PRESENT != 0) {
                    let pte = level(pt & ADDRESS, k);
                    let address = BASE + ((i as u64) << 30 | (j as u64) << 21 | (k as u64) << 12);
                    if pte & PRESENT != 0 && (BASE..END).contains(&address) {
                        let to = child.map(address, pte & WRITABLE != 0, pte & NO_EXECUTE == 0)?;
                        unsafe {
                            core::ptr::copy_nonoverlapping((pte & ADDRESS) as *const u8, to as *mut u8, PAGE as usize)
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// fork (and clone without CLONE_VM): a copy of the whole program.
    fn fork(&mut self, frame: &Frame, stack: u64) -> i64 {
        if self.own.live.load(Ordering::Acquire) != 1 {
            return ENOSYS; // not with several threads
        }
        if self.shared.family.lock().iter().filter(|c| !c.reaped).count() >= 16 {
            return EAGAIN;
        }
        let Ok(mut child) = Process::new() else { return ENOMEM };
        if self.copy_memory(&mut child).is_err() {
            return ENOMEM;
        }
        (child.next_mapping, child.brk, child.aux) = (self.next_mapping, self.brk, self.aux);
        child.output_terminal = self.output_terminal;
        child.files = self.files.clone();
        child.stdio = self.stdio.clone();
        child.handlers = self.handlers;
        child.own.blocked.store(self.own.blocked.load(Ordering::Acquire), Ordering::Release);
        child.shared = self.shared.clone();
        child.own.live.store(1, Ordering::Release);
        let (id, own) = (child.id, child.own.clone());
        let pointer = &mut *child as *mut Process as usize;
        let (handle, _) = task::spawn_thread(
            frame.thread_copy(if stack != 0 { stack } else { frame.rsp }),
            child.root,
            pointer,
            task::fs_base(),
            0,
        );
        self.shared.table.lock().push((id, own.clone()));
        self.shared.family.lock().push(Child { id, parent: self.id, own, handle, reaped: false, process: child });
        id as i64
    }

    /// execve: the program is replaced by another one in the same process.
    fn exec(&mut self, frame: &mut Frame, path: u64, argv: u64) -> i64 {
        if self.own.live.load(Ordering::Acquire) != 1 {
            return ENOSYS;
        }
        let Some(path) = self.path(path) else { return EFAULT };
        let mut arguments = Vec::new();
        for i in 0..64 {
            if argv == 0 || !self.accessible(argv + i * 8, 8, false) {
                break;
            }
            let pointer = unsafe { ((argv + i * 8) as *const u64).read_unaligned() };
            if pointer == 0 {
                break;
            }
            match self.path(pointer) {
                Some(a) => arguments.push(a),
                None => return EFAULT,
            }
        }
        let Ok(file) = self.ask(Request::Load(path)) else { return ENOENT };
        let Ok(mut new) = Process::new() else { return ENOMEM };
        let refs: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let Ok(entry) = new.load(&file, &mut |p| self.ask(Request::Load(p.into())).ok()) else { return ENOEXEC };
        let Ok(stack) = new.build_stack(&refs) else { return ENOMEM };
        core::mem::swap(&mut self.root, &mut new.root);
        core::mem::swap(&mut self.pages, &mut new.pages);
        core::mem::swap(&mut self.low, &mut new.low);
        (self.next_mapping, self.brk, self.aux) = (new.next_mapping, new.brk, new.aux);
        (self.windows, self.cmdline, self.win_error, self.gs_base) = (new.windows, new.cmdline, 0, new.gs_base);
        task::set_gs_base(new.gs_base);
        core::mem::swap(&mut self.win_names, &mut new.win_names);
        core::mem::swap(&mut self.winx, &mut new.winx);
        for action in self.handlers.iter_mut() {
            if action.handler != 1 {
                *action = SigAction::default(); // caught signals go back to the default
            }
        }
        task::set_root(self.root); // before the old pages are freed
        task::set_fs_base(0);
        frame.saved = [0; 15];
        frame.rip = entry;
        frame.rsp = stack;
        drop(new);
        0
    }

    /// wait4 for a child made by fork.
    fn wait(&mut self, pid: u64, status: u64, options: u64) -> i64 {
        let pid = pid as i64 as i32;
        loop {
            let (found, any) = {
                let mut family = self.shared.family.lock();
                let mut any = false;
                let mut found = None;
                for c in
                    family.iter_mut().filter(|c| !c.reaped && c.parent == self.id && (pid <= 0 || c.id == pid as u32))
                {
                    any = true;
                    if c.own.live.load(Ordering::Acquire) == 0 {
                        c.reaped = true;
                        found = Some((c.id, c.own.exit_code.load(Ordering::Acquire)));
                        break;
                    }
                }
                (found, any)
            };
            if let Some((id, code)) = found {
                if status != 0 && self.accessible(status, 4, true) {
                    let value: u32 = match code {
                        129..=192 => code as u32 - 128, // ended by that signal
                        _ => (code as u32 & 0xFF) << 8,
                    };
                    unsafe { (status as *mut u32).write_unaligned(value) }
                }
                return id as i64;
            }
            if !any {
                return ECHILD;
            }
            if options & 1 != 0 {
                return 0;
            }
            if self.interrupted() {
                return EINTR;
            }
            self.sleep_unlocked(key(&self.shared.family));
        }
    }

    /// mmap: private memory, anonymous or a copy of part of an open file (nothing is shared or
    /// written back). `MAP_FIXED` places it at `address`, else the kernel chooses.
    fn mmap(&mut self, address: u64, length: u64, protection: u64, flags: u64, descriptor: u64, offset: u64) -> i64 {
        let pages = length.div_ceil(PAGE);
        let (anonymous, fixed) = (flags & 0x20 != 0, flags & 0x10 != 0);
        if pages == 0 || pages > PAGE_LIMIT as u64 || offset % PAGE != 0 || (fixed && address % PAGE != 0) {
            return EINVAL;
        }
        let content = if anonymous {
            Vec::new()
        } else {
            let Some(file) = self.file(descriptor).filter(|f| !f.dir && f.pipe.is_none()) else { return EBADF };
            if file.ranged.is_some() {
                let path = file.path.clone();
                match self.ask(Request::ReadAt(path, offset, length.min(PAGE_LIMIT as u64 * PAGE) as usize)) {
                    Ok(bytes) => bytes,
                    Err(_) => return EIO,
                }
            } else {
                let from = (offset as usize).min(file.data.len());
                file.data[from..file.data.len().min(from + length as usize)].to_vec()
            }
        };
        let start = if fixed { address } else { self.next_mapping };
        let (write, execute) = (protection & 2 != 0, protection & 4 != 0);
        for i in 0..pages {
            let page = start + i * PAGE;
            if self.map(page, write, execute).is_err() {
                return ENOMEM;
            }
            if fixed {
                // a fixed mapping replaces what was there
                let Some(physical) = self.translate(page, false) else { return ENOMEM };
                unsafe { core::ptr::write_bytes(physical as *mut u8, 0, PAGE as usize) }
            }
        }
        if !content.is_empty() && self.copy_in(start, &content, write, execute).is_err() {
            return ENOMEM;
        }
        if !fixed {
            self.next_mapping += (pages + 1) * PAGE;
        }
        start as i64
    }

    /// An error answer from the file server as a system call result.
    fn errno(error: &str) -> i64 {
        match error {
            "not found" => ENOENT,
            "file exists" => EEXIST,
            "read-only filesystem" => -30,
            e if e.contains("not empty") => -39,
            _ => EIO,
        }
    }

    /// unlink, rmdir, mkdir: one request with a path.
    fn change(&mut self, path: u64, make: fn(String) -> Request) -> i64 {
        let Some(path) = self.path(path) else { return EFAULT };
        match self.ask(make(path)) {
            Ok(_) => 0,
            Err(e) => Self::errno(e),
        }
    }

    fn rename(&mut self, from: u64, to: u64) -> i64 {
        let (Some(from), Some(to)) = (self.path(from), self.path(to)) else { return EFAULT };
        match self.ask(Request::Rename(from, to)) {
            Ok(_) => 0,
            Err(e) => Self::errno(e),
        }
    }

    /// 0 if the path exists, else the error.
    fn exists(&mut self, path: u64) -> i64 {
        match self.path(path).map(|p| self.lookup(&p)) {
            Some(Ok(_)) => 0,
            Some(Err(e)) => e,
            None => EFAULT,
        }
    }

    /// ftruncate and fsync: the data of a file open for writing.
    fn truncate(&mut self, descriptor: u64, length: u64) -> i64 {
        let Some(file) = self.file(descriptor).filter(|f| f.writing) else { return EBADF };
        if file.ranged.is_some() {
            let path = file.path.clone();
            if self.ask(Request::SetLen(path, length)).is_err() {
                return EIO;
            }
            if let Some(file) = self.file(descriptor) {
                file.ranged = Some(length);
            }
            return 0;
        }
        if length as usize > FILE_LIMIT {
            return EFBIG;
        }
        file.data.resize(length as usize, 0);
        0
    }

    fn sync_file(&mut self, descriptor: u64) -> i64 {
        let Some(file) = self.file(descriptor) else { return EBADF };
        if !file.writing {
            return 0;
        }
        let (path, data) = (file.path.clone(), file.data.clone());
        match self.ask(Request::Store(path, data)) {
            Ok(_) => 0,
            Err(_) => EIO,
        }
    }

    /// pread64: reads at an offset, the position stays.
    fn pread(&mut self, descriptor: u64, address: u64, length: u64, offset: u64) -> i64 {
        let Some(file) = self.file(descriptor).filter(|f| !f.dir && f.pipe.is_none() && !f.writing) else {
            return EBADF;
        };
        let from = (offset as usize).min(file.data.len());
        let n = (length as usize).min(file.data.len() - from);
        if !self.accessible(address, n as u64, true) {
            return EFAULT;
        }
        let Some(file) = self.file(descriptor) else { return EBADF };
        unsafe { core::ptr::copy_nonoverlapping(file.data[from..from + n].as_ptr(), address as *mut u8, n) }
        n as i64
    }

    /// mprotect: pages only become writable or executable here, never less.
    fn protect(&mut self, address: u64, length: u64, protection: u64) -> i64 {
        if address % PAGE != 0 || length > 1 << 32 {
            return EINVAL;
        }
        let mut page = address;
        while page < address + length.div_ceil(PAGE) * PAGE {
            if !self.user_address(page) {
                return ENOMEM;
            }
            if protection & 6 != 0 && self.map(page, protection & 2 != 0, protection & 4 != 0).is_err() {
                return ENOMEM;
            }
            page += PAGE;
        }
        0
    }

    fn read_input(&mut self, address: u64, length: u64) -> i64 {
        let length = length.min(4096);
        if !self.accessible(address, length, true) {
            return EFAULT;
        }
        loop {
            // the end is looked at first: lines typed before it are still read
            let end = self.shared.input_end.load(Ordering::Acquire) || self.shared.kill.load(Ordering::Acquire);
            let data: Vec<u8> = {
                let mut input = self.shared.input.lock();
                let n = input.len().min(length as usize);
                input.drain(..n).collect()
            };
            if !data.is_empty() || length == 0 || end {
                unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), address as *mut u8, data.len()) }
                return data.len() as i64;
            }
            self.sleep_unlocked(key(&self.shared.input));
        }
    }

    /// lseek. Seeking past the end of a written file fills it with zeros on the
    /// next write.
    fn seek(&mut self, descriptor: u64, offset: u64, whence: u64) -> i64 {
        let Some(file) = self.file(descriptor) else { return EBADF };
        let base = match whence {
            0 => 0,
            1 => file.at,
            2 => file.len() as usize,
            _ => return EINVAL,
        };
        let limit = if file.ranged.is_some() { i64::MAX } else { FILE_LIMIT as i64 };
        match (base as i64).checked_add(offset as i64) {
            Some(at) if (0..=limit).contains(&at) => {
                file.at = at as usize;
                at
            }
            _ => EINVAL,
        }
    }

    fn read(&mut self, descriptor: u64, address: u64, length: u64) -> i64 {
        if descriptor == 0 && self.stdio[0].is_none() {
            return self.read_input(address, length);
        }
        if let Some(end) = self.file(descriptor).and_then(|f| f.pipe.clone()) {
            return self.read_pipe(&end, address, length);
        }
        let Some(file) = self.file(descriptor).filter(|f| !f.dir) else { return EBADF };
        if let Some(size) = file.ranged {
            let (path, at) = (file.path.clone(), file.at);
            let length = (length as usize).min(1 << 20).min(size.saturating_sub(at as u64) as usize);
            if !self.accessible(address, length as u64, true) {
                return EFAULT;
            }
            let bytes = match self.ask(Request::ReadAt(path, at as u64, length)) {
                Ok(bytes) => bytes,
                Err(_) => return EIO,
            };
            let n = bytes.len().min(length);
            unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), address as *mut u8, n) }
            if let Some(file) = self.file(descriptor) {
                file.at += n;
            }
            return n as i64;
        }
        let (at, available) = (file.at, file.data.len().saturating_sub(file.at));
        let length = (length as usize).min(available);
        if !self.accessible(address, length as u64, true) {
            return EFAULT;
        }
        let Some(file) = self.file(descriptor) else { return EBADF };
        unsafe { core::ptr::copy_nonoverlapping(file.data[at..at + length].as_ptr(), address as *mut u8, length) }
        file.at += length;
        length as i64
    }

    fn read_pipe(&mut self, end: &PipeEnd, address: u64, length: u64) -> i64 {
        if end.write {
            return EBADF;
        }
        let length = length.min(1 << 16);
        if !self.accessible(address, length, true) {
            return EFAULT;
        }
        loop {
            // the writers are looked at first: bytes written before the last close are still read
            let open = end.pipe.writers.load(Ordering::Acquire) != 0;
            let data: Vec<u8> = {
                let mut bytes = end.pipe.bytes.lock();
                let n = bytes.len().min(length as usize);
                bytes.drain(..n).collect()
            };
            if !data.is_empty() || length == 0 || !open {
                unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), address as *mut u8, data.len()) }
                if !data.is_empty() {
                    task::wake(key(&*end.pipe)); // room for a waiting writer
                }
                return data.len() as i64;
            }
            if self.interrupted() {
                return EINTR;
            }
            self.sleep_unlocked(key(&*end.pipe));
        }
    }

    fn write_pipe(&mut self, end: &PipeEnd, address: u64, length: u64) -> i64 {
        if !end.write {
            return EBADF;
        }
        let length = length.min(1 << 20);
        if !self.accessible(address, length, false) {
            return EFAULT;
        }
        let data = unsafe { core::slice::from_raw_parts(address as *const u8, length as usize) }.to_vec();
        let mut done = 0;
        while done < data.len() {
            if end.pipe.readers.load(Ordering::Acquire) == 0 {
                return if done > 0 { done as i64 } else { EPIPE };
            }
            {
                let mut bytes = end.pipe.bytes.lock();
                let room = PIPE_SIZE.saturating_sub(bytes.len()).min(data.len() - done);
                bytes.extend(&data[done..done + room]);
                done += room;
            }
            task::wake(key(&*end.pipe));
            if done < data.len() {
                if self.interrupted() {
                    return EINTR;
                }
                self.sleep_unlocked(key(&*end.pipe));
            }
        }
        length as i64
    }

    /// pipe2: two descriptors, read end first.
    fn pipe(&mut self, address: u64) -> i64 {
        if !self.accessible(address, 8, true) {
            return EFAULT;
        }
        let pipe = Arc::new(Pipe::default());
        let open = |end: PipeEnd| OpenFile {
            pipe: Some(end),
            path: String::new(),
            data: Vec::new(),
            at: 0,
            writing: false,
            dir: false,
            ranged: None,
        };
        let first = self.files.iter().position(Option::is_none).unwrap_or(self.files.len());
        if first + 1 >= OPEN_LIMIT {
            return EMFILE;
        }
        let read = self.add_file(Some(open(PipeEnd::new(&pipe, false))), first);
        let second = self.files.iter().position(Option::is_none).unwrap_or(self.files.len());
        let write = self.add_file(Some(open(PipeEnd::new(&pipe, true))), second);
        unsafe { (address as *mut [i32; 2]).write_unaligned([read as i32, write as i32]) }
        0
    }

    /// dup, dup2, dup3: `new` is the wanted descriptor, or None for the lowest free one.
    fn duplicate(&mut self, old: u64, new: Option<u64>) -> i64 {
        let copy = if old < 3 { self.stdio[old as usize].clone() } else { self.file(old).cloned() };
        if old >= 3 && copy.is_none() || old < 3 && old > 2 {
            return EBADF;
        }
        match new {
            Some(n) if n == old => n as i64,
            Some(n) if n < 3 => {
                self.stdio[n as usize] = copy; // None: back to the terminal
                n as i64
            }
            Some(n) => {
                let Some(copy) = copy else { return EBADF };
                let index = (n - 3) as usize;
                if index >= OPEN_LIMIT {
                    return EBADF;
                }
                if index >= self.files.len() {
                    self.files.resize(index + 1, None);
                }
                self.files[index] = Some(copy);
                n as i64
            }
            None => {
                let Some(copy) = copy else { return EBADF };
                let free = self.files.iter().position(Option::is_none).unwrap_or(self.files.len());
                if free >= OPEN_LIMIT {
                    return EMFILE;
                }
                self.add_file(Some(copy), free)
            }
        }
    }

    fn write(&mut self, descriptor: u64, address: u64, length: u64) -> i64 {
        if let Some(end) = self.file(descriptor).and_then(|f| f.pipe.clone()) {
            return self.write_pipe(&end, address, length);
        }
        let console = (descriptor == 1 || descriptor == 2) && self.stdio[descriptor as usize].is_none();
        let length = length.min(if console { 4096 } else { 1 << 20 });
        if !console && self.file(descriptor).is_none_or(|f| !f.writing) {
            return EBADF;
        }
        if !self.accessible(address, length, false) {
            return EFAULT;
        }
        // copied, so that user memory is not read under the console lock
        let data = unsafe { core::slice::from_raw_parts(address as *const u8, length as usize) }.to_vec();
        if console {
            console::print_for(self.output_terminal, &console::text_from_bytes(&data));
        } else if let Some(file) = self.file(descriptor) {
            let end = file.at + data.len();
            if file.ranged.is_none() && end > FILE_LIMIT {
                // grew past what is held in memory: stored as it is, from here on written through
                let (path, contents) = (file.path.clone(), core::mem::take(&mut file.data));
                let size = contents.len() as u64;
                if self.ask(Request::Store(path, contents)).is_err() {
                    return EIO;
                }
                let Some(file) = self.file(descriptor) else { return EBADF };
                file.ranged = Some(size);
            }
            let Some(file) = self.file(descriptor) else { return EBADF };
            if file.ranged.is_some() {
                let (path, at) = (file.path.clone(), file.at as u64);
                if self.ask(Request::WriteAt(path, at, data)).is_err() {
                    return EIO;
                }
                if let Some(file) = self.file(descriptor) {
                    file.at = end;
                    file.ranged = file.ranged.map(|s| s.max(end as u64));
                }
                return length as i64;
            }
            if end > FILE_LIMIT {
                return EFBIG;
            }
            if end > file.data.len() {
                file.data.resize(end, 0);
            }
            file.data[file.at..end].copy_from_slice(&data);
            file.at = end;
        }
        length as i64
    }

    /// `struct stat` for a descriptor: type, size and block size.
    fn fstat(&mut self, descriptor: u64, address: u64) -> i64 {
        let (mode, size) = if descriptor <= 2 && self.stdio[descriptor as usize].is_none() {
            (0o020620u32, 0u64) // a terminal
        } else if self.file(descriptor).is_some_and(|f| f.pipe.is_some()) {
            (0o010600, 0) // a pipe
        } else if let Some(file) = self.file(descriptor) {
            if file.dir { (0o040755, 0) } else { (0o100755, file.data.len() as u64) }
        } else {
            return EBADF;
        };
        self.fill_stat(address, mode, size)
    }

    fn fill_stat(&mut self, address: u64, mode: u32, size: u64) -> i64 {
        if !self.accessible(address, 144, true) {
            return EFAULT;
        }
        let mut stat = [0u8; 144];
        stat[16..24].copy_from_slice(&1u64.to_le_bytes()); // one link
        stat[24..28].copy_from_slice(&mode.to_le_bytes());
        stat[48..56].copy_from_slice(&size.to_le_bytes());
        stat[56..64].copy_from_slice(&4096u64.to_le_bytes());
        stat[64..72].copy_from_slice(&size.div_ceil(512).to_le_bytes());
        unsafe { core::ptr::copy_nonoverlapping(stat.as_ptr(), address as *mut u8, 144) }
        0
    }

    /// readv and writev: the vectors one after the other, stopping at a short transfer.
    fn vectored(&mut self, write: bool, descriptor: u64, vectors: u64, count: u64) -> i64 {
        if count > 16 {
            return EINVAL;
        }
        if !self.accessible(vectors, count * 16, false) {
            return EFAULT;
        }
        let mut total = 0;
        for i in 0..count {
            let [address, length] = unsafe { (vectors as *const [u64; 2]).add(i as usize).read_unaligned() };
            if length == 0 {
                continue;
            }
            let done =
                if write { self.write(descriptor, address, length) } else { self.read(descriptor, address, length) };
            if done < 0 {
                return if total > 0 { total } else { done };
            }
            total += done;
            if (done as u64) < length {
                break;
            }
        }
        total
    }

    /// brk: the heap grows in pages and never shrinks.
    fn set_brk(&mut self, address: u64) -> i64 {
        if address > self.brk && address <= BRK_BASE + BRK_LIMIT {
            let mut page = self.brk.div_ceil(PAGE) * PAGE;
            while page < address {
                if self.map(page, true, false).is_err() {
                    return self.brk as i64;
                }
                page += PAGE;
            }
            self.brk = address;
        }
        self.brk as i64
    }

    fn close(&mut self, descriptor: u64) -> i64 {
        if descriptor < 3 {
            self.stdio[descriptor as usize] = None;
            return 0;
        }
        let slot = descriptor.checked_sub(3).and_then(|i| self.files.get_mut(i as usize));
        let Some(file) = slot.and_then(Option::take) else { return EBADF };
        if file.writing && file.ranged.is_none() && self.ask(Request::Store(file.path, file.data)).is_err() {
            return EIO;
        }
        0
    }

    /// The stack as the Linux ABI expects it: argc, argv, null, envp null, auxv.
    fn build_stack(&mut self, arguments: &[&str]) -> Result<u64, &'static str> {
        let mut at = STACK_TOP - STACK_SIZE;
        while at < STACK_TOP {
            self.map(at, true, false)?;
            at += PAGE;
        }
        let mut top = STACK_TOP;
        if self.windows {
            // the command line (GetCommandLineA), then the stack as a Win64 entry point expects it:
            // a return address (none), 32 bytes of shadow space, and rsp + 8 aligned to 16
            let mut line = String::new();
            for (i, argument) in arguments.iter().take(32).enumerate() {
                if i > 0 {
                    line.push(' ');
                }
                if argument.contains(' ') {
                    line.push('"');
                    line.push_str(argument);
                    line.push('"');
                } else {
                    line.push_str(argument);
                }
            }
            let mut text = line.into_bytes();
            text.truncate(1000);
            text.push(0);
            top = (top - 16 - text.len() as u64) & !15;
            self.copy_in(top, &text, true, false)?;
            self.cmdline = top;
            self.set_arguments(arguments, &String::from_utf8_lossy(&text[..text.len() - 1]))?;
            let rsp = (top - 0x40) & !15;
            return Ok(rsp - 8);
        }
        let mut pointers = Vec::new();
        for argument in arguments.iter().take(32) {
            let mut text: Vec<u8> = argument.bytes().take(256).collect();
            text.push(0);
            top -= text.len() as u64;
            self.copy_in(top, &text, true, false)?;
            pointers.push(top);
        }
        let random = random_bytes::<16>();
        top -= 16;
        self.copy_in(top, &random, true, false)?;
        let mut words = alloc::vec![pointers.len() as u64];
        words.extend_from_slice(&pointers);
        words.extend_from_slice(&[0, 0, 6, PAGE, 25, top, 23, 0]); // argv, envp, AT_PAGESZ, AT_RANDOM, AT_SECURE
        if self.aux[0] != 0 {
            words.extend_from_slice(&[3, self.aux[0], 4, self.aux[1], 5, self.aux[2], 9, self.aux[3]]); // AT_PHDR, AT_PHENT, AT_PHNUM, AT_ENTRY
            words.extend_from_slice(&[7, self.aux[4]]); // AT_BASE: where the interpreter lies (0 if none)
        }
        words.extend_from_slice(&[0, 0]); // AT_NULL
        top = (top - words.len() as u64 * 8) & !15;
        let data: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        self.copy_in(top, &data, true, false)?;
        Ok(top)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        for &page in &self.pages {
            unsafe { dealloc(page as *mut u8, page_layout()) }
        }
    }
}

/// Runs a program and waits for it, serving its file requests. Characters from
/// `keys` become its standard input, line by line; Ctrl+D ends the input, Esc or
/// Ctrl+C kills the program. Without `keys` the input is empty. Files still
/// open for writing at the end are not stored. Returns the exit code.
pub fn run(
    file: &[u8],
    arguments: &[&str],
    serve: impl FnMut(Request) -> Response,
    keys: Option<impl FnMut() -> Option<char>>,
) -> Result<i32, String> {
    run_with(None, console::NO_TERMINAL, file, arguments, serve, keys)
}

fn run_with(
    job: Option<u32>,
    output_terminal: u8,
    file: &[u8],
    arguments: &[&str],
    mut serve: impl FnMut(Request) -> Response,
    mut keys: Option<impl FnMut() -> Option<char>>,
) -> Result<i32, String> {
    let mut process = Process::new()?;
    process.output_terminal = output_terminal;
    let entry = process.load(file, &mut |p| serve(Request::Load(p.into())).ok())?;
    let stack = process.build_stack(arguments)?;
    let shared = process.shared.clone();
    if let Some(id) = job
        && let Some(j) = JOBS.lock().iter_mut().find(|j| j.id == id)
    {
        j.shared = Some(shared.clone());
    }
    let own = process.own.clone();
    // from here until the thread has ended, only it touches `process`
    let pointer = &mut *process as *mut Process;
    own.live.store(1, Ordering::Release);
    shared.table.lock().push((process.id, own.clone()));
    let handle = task::spawn_user(entry, stack, process.root, pointer as usize, process.gs_base);
    shared.input_end.store(keys.is_none(), Ordering::Release);
    let mut line = String::new();
    let over = || {
        handle.finished()
            && own.threads.lock().iter().all(|h| h.finished())
            && shared
                .family
                .lock()
                .iter()
                .all(|c| c.handle.finished() && c.own.threads.lock().iter().all(|h| h.finished()))
    };
    while !over() {
        let mut typed = false;
        while let Some(c) = keys.as_mut().and_then(|k| k()) {
            typed = true;
            match c {
                '\x1b' | '\x03' => shared.kill.store(true, Ordering::Release),
                '\x04' => {
                    shared.input.lock().extend_from_slice(line.as_bytes());
                    line.clear();
                    shared.input_end.store(true, Ordering::Release);
                }
                '\r' | '\n' => {
                    console::print_for(output_terminal, "\n");
                    line.push('\n');
                    let mut input = shared.input.lock();
                    if input.len() + line.len() <= 1 << 16 {
                        input.extend_from_slice(line.as_bytes());
                    }
                    line.clear();
                }
                '\x08' | '\x7F' => {
                    let cells = text::erase_char(&mut line);
                    console::print_for(output_terminal, &"\x08".repeat(cells));
                }
                c => {
                    if line.len() < 4096 && text::type_char(&mut line, c) {
                        console::print_for(output_terminal, c.encode_utf8(&mut [0; 4]));
                    }
                }
            }
        }
        if typed {
            task::wake(key(&shared.input)); // also for kill and the end of input
        }
        let request = shared.request.lock().take();
        if let Some(request) = request {
            let response = serve(request);
            *shared.response.lock() = Some(response);
            task::wake(key(&shared.response));
            continue; // the next request may follow at once
        }
        task::wait(key(&shared.request), 1);
    }
    shared.table.lock().clear();
    drop(core::mem::take(&mut *shared.family.lock())); // the children's memory
    drop(process);
    Ok(own.exit_code.load(Ordering::Acquire))
}

/// A program started in the background with `run file &`.
struct Job {
    id: u32,
    name: String,
    shared: Option<Arc<Shared>>,
    /// None while running, then the exit code.
    exit: Option<i32>,
    /// A program a terminal window waits for: it reads that terminal's keys.
    terminal: Option<u8>,
}

static JOBS: Lock<Vec<Job>> = Lock::new(Vec::new());
static NEXT_JOB: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);
/// Keys typed for programs that run in a terminal window, by program.
static JOB_KEYS: Lock<Vec<(u32, alloc::collections::VecDeque<char>)>> = Lock::new(Vec::new());
/// Programs of terminal windows that ended: terminal, program, what to print.
static FINISHED: Lock<Vec<(u8, u32, String)>> = Lock::new(Vec::new());
static BG_REQUESTS: Lock<Vec<(u32, Request)>> = Lock::new(Vec::new());
static BG_RESPONSES: Lock<Vec<(u32, Response)>> = Lock::new(Vec::new());

/// Starts a program on a thread of its own. Its file requests wait in a queue that
/// the shell serves (`next_background_request`) whenever it is at the prompt.
pub fn start_background(name: &str, file: Vec<u8>, arguments: Vec<String>) -> Result<u32, String> {
    {
        let jobs = JOBS.lock();
        if jobs.iter().filter(|j| j.exit.is_none()).count() >= 8 {
            return Err(String::from("too many programs in the background"));
        }
    }
    let id = NEXT_JOB.fetch_add(1, Ordering::Relaxed);
    {
        let mut jobs = JOBS.lock();
        jobs.retain(|j| j.exit.is_none()); // finished ones were reported when they ended
        jobs.push(Job { id, name: String::from(name), shared: None, exit: None, terminal: None });
    }
    let label = String::from(name);
    let owner = console::origin();
    task::spawn(move || {
        let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let serve = |request| {
            BG_REQUESTS.lock().push((id, request));
            task::wake(key(&BG_REQUESTS));
            loop {
                let mut responses = BG_RESPONSES.lock();
                if let Some(at) = responses.iter().position(|(i, _)| *i == id) {
                    return responses.remove(at).1;
                }
                drop(responses);
                task::wait(key(&BG_RESPONSES), 1);
            }
        };
        let code = match run_with(Some(id), owner, &file, &words, serve, None::<fn() -> Option<char>>) {
            Ok(code) => code,
            Err(e) => {
                console::print_for(
                    owner,
                    &alloc::format!(
                        "[{id}] {label}: {e}
"
                    ),
                );
                -1
            }
        };
        console::print_for(
            owner,
            &alloc::format!(
                "[{id}] {label} finished, exit code {code}
"
            ),
        );
        if let Some(j) = JOBS.lock().iter_mut().find(|j| j.id == id) {
            j.exit = Some(code);
        }
    });
    Ok(id)
}

/// Starts a program that a terminal window runs in the foreground, on a thread of its own, so
/// that several terminals can each run one at the same time. Its file requests are served like
/// those of background programs; keys come from `job_key`; the end is reported by `take_finished`.
pub fn start_interactive(arguments: Vec<String>, terminal: u8) -> Result<u32, String> {
    let Some(path) = arguments.first().cloned() else { return Err(String::from("usage: run <file> [arguments]")) };
    {
        let jobs = JOBS.lock();
        if jobs.iter().filter(|j| j.exit.is_none()).count() >= 8 {
            return Err(String::from("too many programs running"));
        }
    }
    let id = NEXT_JOB.fetch_add(1, Ordering::Relaxed);
    {
        let mut jobs = JOBS.lock();
        jobs.retain(|j| j.exit.is_none());
        jobs.push(Job { id, name: path.clone(), shared: None, exit: None, terminal: Some(terminal) });
    }
    JOB_KEYS.lock().push((id, alloc::collections::VecDeque::new()));
    task::spawn(move || {
        let serve = |request| {
            BG_REQUESTS.lock().push((id, request));
            task::wake(key(&BG_REQUESTS));
            loop {
                let mut responses = BG_RESPONSES.lock();
                if let Some(at) = responses.iter().position(|(i, _)| *i == id) {
                    return responses.remove(at).1;
                }
                drop(responses);
                task::wait(key(&BG_RESPONSES), 1);
            }
        };
        let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let keys = move || {
            let mut all = JOB_KEYS.lock();
            all.iter_mut().find(|(i, _)| *i == id).and_then(|(_, q)| q.pop_front())
        };
        let outcome = match serve(Request::Load(path.clone())) {
            Ok(file) => run_with(Some(id), terminal, &file, &words, serve, Some(keys)),
            Err(e) => Err(String::from(e)),
        };
        let (code, text) = match outcome {
            Ok(0) => (0, String::new()),
            Ok(code) => (code, alloc::format!("exit code {code}\n")),
            Err(e) => (-1, alloc::format!("error: {e}\n")),
        };
        JOB_KEYS.lock().retain(|(i, _)| *i != id);
        if let Some(j) = JOBS.lock().iter_mut().find(|j| j.id == id) {
            j.exit = Some(code);
        }
        FINISHED.lock().push((terminal, id, text));
    });
    Ok(id)
}

/// A key typed in the terminal of program `id`.
pub fn job_key(id: u32, c: char) {
    if let Some((_, queue)) = JOB_KEYS.lock().iter_mut().find(|(i, _)| *i == id)
        && queue.len() < 256
    {
        queue.push_back(c);
    }
}

/// Programs of terminal windows that have ended since the last call.
pub fn take_finished() -> Vec<(u8, u32, String)> {
    core::mem::take(&mut *FINISHED.lock())
}

/// What the shell waits on while it is idle: woken by a request of a background program.
pub fn background_key() -> usize {
    key(&BG_REQUESTS)
}

/// The next file request of a background program, if one waits.
pub fn next_background_request() -> Option<(u32, Request)> {
    let mut queue = BG_REQUESTS.lock();
    (!queue.is_empty()).then(|| queue.remove(0))
}

pub fn answer_background(id: u32, response: Response) {
    BG_RESPONSES.lock().push((id, response));
    task::wake(key(&BG_RESPONSES));
}

/// One line per background program, for `ps`.
pub fn job_list() -> Vec<String> {
    JOBS.lock()
        .iter()
        .map(|j| match j.exit {
            None => alloc::format!("{:>3}  running   {}", j.id, j.name),
            Some(code) => alloc::format!("{:>3}  done ({code})  {}", j.id, j.name),
        })
        .collect()
}

/// Asks a background program to end (like Ctrl+C).
pub fn kill_job(id: u32) -> Result<(), &'static str> {
    let jobs = JOBS.lock();
    let job = jobs.iter().find(|j| j.id == id).ok_or("no such program")?;
    if job.exit.is_some() {
        return Err("it has finished already");
    }
    let shared = job.shared.as_ref().ok_or("it is still starting")?;
    shared.kill.store(true, Ordering::Release);
    task::wake(key(&shared.input));
    Ok(())
}

/// The process of the running thread, if it is a user thread.
fn current() -> Option<&'static mut Process> {
    // A process has one thread, and `run` keeps it alive until that has ended.
    unsafe { (task::current_process() as *mut Process).as_mut() }
}

/// Ends the running user thread. Interrupts must be off; the caller switches.
fn end(code: i32) {
    if let Some(p) = current() {
        p.thread_exit(true, code); // counts the thread, closes the files, wakes wait4
    }
    task::exit_user();
}

/// A CPU exception in user mode ends the program, not the system.
pub fn fault(frame: &Frame, address: u64) {
    println!(
        "program stopped: CPU exception {}, error {:x}, RIP {:x}, address {address:x}",
        frame.vector, frame.error, frame.rip
    );
    end(139);
}

/// Called before returning to user mode: true if the thread was ended instead.
pub fn killed(frame: &mut Frame) -> bool {
    killed_for(current(), frame)
}

/// The same for a caller that already has its process: the scheduler is not
/// asked again, which on every system call would be a lock shared by all CPUs.
fn killed_for(process: Option<&mut Process>, frame: &mut Frame) -> bool {
    let Some(p) = process else { return false };
    if p.shared.kill.load(Ordering::Acquire) {
        end(130);
        return true;
    }
    if p.own.exiting.load(Ordering::Acquire) {
        p.thread_exit(false, 0); // another thread ended the program
        task::exit_user();
        return true;
    }
    deliver(p, frame)
}

/// Runs the first waiting signal: ignores it, ends the program, or sends the
/// thread into its handler (the context is kept on the user stack for sigreturn).
fn deliver(p: &mut Process, frame: &mut Frame) -> bool {
    loop {
        let ready = p.own.pending.load(Ordering::Acquire) & !p.own.blocked.load(Ordering::Acquire);
        if ready == 0 {
            return false;
        }
        let signal = ready.trailing_zeros() as u64 + 1;
        p.own.pending.fetch_and(!(1 << (signal - 1)), Ordering::AcqRel);
        let action = p.handlers[signal as usize];
        match action.handler {
            1 => continue,
            // SIGCHLD, SIGCONT, SIGURG, SIGWINCH are ignored by default
            0 if matches!(signal, 17 | 18 | 23 | 28) => continue,
            0 => {
                end(128 + signal as i32);
                return true;
            }
            handler => {
                let info = (frame.rsp.wrapping_sub(128 + 128)) & !15; // siginfo, below the red zone
                let context = info.wrapping_sub(CONTEXT_WORDS * 8) & !15;
                let start = context.wrapping_sub(8); // the return address: the restorer
                if !p.accessible(start, info + 128 - start, true) {
                    end(139);
                    return true;
                }
                let mut words = [0u64; CONTEXT_WORDS as usize];
                words[..15].copy_from_slice(&frame.saved);
                (words[15], words[16], words[17]) = (frame.rip, frame.rsp, frame.rflags);
                words[18] = p.own.blocked.load(Ordering::Acquire);
                let mut siginfo = [0u64; 16];
                siginfo[0] = signal; // si_signo
                unsafe {
                    (start as *mut u64).write_unaligned(action.restorer);
                    (context as *mut [u64; CONTEXT_WORDS as usize]).write_unaligned(words);
                    (info as *mut [u64; 16]).write_unaligned(siginfo);
                }
                let mut blocked = p.own.blocked.load(Ordering::Acquire) | action.mask;
                if action.flags & SA_NODEFER == 0 {
                    blocked |= 1 << (signal - 1);
                }
                p.own.blocked.store(blocked & !UNCATCHABLE, Ordering::Release);
                if action.flags & SA_RESETHAND != 0 {
                    p.handlers[signal as usize] = SigAction::default();
                }
                frame.rip = handler;
                frame.rsp = start;
                (frame.saved[9], frame.saved[10], frame.saved[11]) = (signal, info, context); // rdi, rsi, rdx
                return false;
            }
        }
    }
}

const ENOENT: i64 = -2;
const EIO: i64 = -5;
const EBADF: i64 = -9;
const ENOMEM: i64 = -12;
const EFAULT: i64 = -14;
const ENOTTY: i64 = -25;
const EINVAL: i64 = -22;
const EEXIST: i64 = -17;
const EMFILE: i64 = -24;
const EFBIG: i64 = -27;
const ENOSYS: i64 = -38;

/// Random bytes for the auxiliary vector and `getrandom`.
fn random_bytes<const N: usize>() -> [u8; N] {
    crate::rng::bytes()
}

fn a_op(op: u64) -> u64 {
    op & 127
}

fn d_val(value: u64) -> u64 {
    value
}

fn e_timeout(pointer: u64) -> u64 {
    pointer
}

/// Handles `syscall`. True if the thread has ended. Interrupts are off on entry
/// and on return.
pub fn syscall(frame: &mut Frame) -> bool {
    // rax; arguments rdi, rsi, rdx, r10
    let number = frame.saved[14];
    let (a, b, c, d) = (frame.saved[9], frame.saved[10], frame.saved[11], frame.saved[5]);
    let (e, f) = (frame.saved[7], frame.saved[6]); // r8, r9
    let Some(process) = current() else { return false };
    // the process outlives this call: `run` waits for all its threads
    let own: &Own = unsafe { &*Arc::as_ptr(&process.own) };
    cpu::sti();
    // These touch nothing of the process that another thread could change, so
    // threads do not wait for each other in them (futex, clocks, sleep, ids).
    if process.windows {
        return winapi::dispatch(process, own, frame);
    }
    let free = matches!(number, 24 | 35 | 230 | 39 | 186 | 202 | 28 | 204 | 228 | 318 | 96 | 158 | 218);
    if !free {
        own.lock();
    }
    if number == 60 || number == 231 {
        process.thread_exit(number == 231, a as i32 & 0xFF);
        own.unlock();
        cpu::cli();
        task::exit_user();
        return true;
    }
    let result: i64 = match number {
        0 => process.read(a, b, c),
        1 => process.write(a, b, c),
        2 => process.open(a, b),
        // openat, relative to the current directory only (AT_FDCWD)
        257 if a as i32 == -100 => process.open(b, c),
        3 => process.close(a),
        22 | 293 => process.pipe(a),
        32 => process.duplicate(a, None),
        33 | 292 if a != b || number == 33 => process.duplicate(a, Some(b)),
        // fcntl: duplicate, and flags that mean nothing here
        72 => match b {
            0 | 1030 => process.duplicate(a, None),
            1 | 3 => 0,
            2 | 4 => 0,
            _ => EINVAL,
        },
        5 => process.fstat(a, b),
        // newfstatat on an open descriptor (empty path); other paths are not supported
        262 if c != 0 && process.accessible(b, 1, false) && unsafe { *(b as *const u8) } == 0 && d & 0x1000 != 0 => {
            process.fstat(a, c)
        }
        // stat, lstat, newfstatat with a path, access
        4 => process.stat_path(a, b, true),
        6 => process.stat_path(a, b, false),
        262 => process.stat_path(b, c, d & 0x100 == 0), // AT_SYMLINK_NOFOLLOW
        21 => match process.path(a).map(|p| process.lookup(&p)) {
            Some(Ok(_)) => 0,
            Some(Err(e)) => e,
            None => EFAULT,
        },
        89 => ENOENT,
        217 => process.getdents(a, b, c),
        19 => process.vectored(false, a, b, c),
        20 => process.vectored(true, a, b, c),
        // poll: standard descriptors and open files are ready
        7 if b <= 16 && process.accessible(a, b * 8, true) => {
            let mut ready = 0;
            for i in 0..b {
                let entry = (a + i * 8) as *mut u8;
                let (descriptor, events) =
                    unsafe { ((entry as *const i32).read_unaligned(), (entry.add(4) as *const i16).read_unaligned()) };
                let valid =
                    (0..=2).contains(&descriptor) || (descriptor >= 3 && process.file(descriptor as u64).is_some());
                let revents: i16 = if valid { events & 5 } else { 0x20 };
                unsafe { (entry.add(6) as *mut i16).write_unaligned(revents) }
                ready += (revents != 0) as i64;
            }
            ready
        }
        12 => process.set_brk(a),
        // mprotect and munmap are accepted and ignored: pages stay as they are
        10 => process.protect(a, b, c),
        11 => 0,
        // signals are never delivered, so setting them up always works
        131 => 0,
        13 => process.sigaction(a, b, c),
        14 => process.sigprocmask(a, b, c),
        15 => process.sigreturn(frame),
        62 => process.send_signal(a as i64, b),
        200 => process.send_signal(process.id as i64, b),
        234 => process.send_signal(a as i64, c),
        // pause: until a signal comes
        34 => {
            while !process.interrupted() {
                process.sleep_unlocked(key(&process.own.pending));
            }
            EINTR
        }
        16 => ENOTTY,
        // uname
        63 if process.accessible(a, 390, true) => {
            let mut fields = [0u8; 390];
            for (i, text) in ["Linux", "derpos", "5.10.0-derpos", "DerpOS", "x86_64", "(none)"].iter().enumerate() {
                fields[i * 65..i * 65 + text.len()].copy_from_slice(text.as_bytes());
            }
            unsafe { core::ptr::copy_nonoverlapping(fields.as_ptr(), a as *mut u8, 390) }
            0
        }
        // sysinfo: uptime, memory (in bytes, mem_unit 1)
        99 if process.accessible(a, 112, true) => {
            let (free, total) = mem::stats();
            let mut out = [0u64; 14];
            out[0] = cpu::ticks() / cpu::TIMER_HZ;
            out[4] = total as u64;
            out[5] = free as u64;
            out[10] = 1; // procs
            out[13] = 1; // mem_unit, at byte 104
            unsafe { core::ptr::copy_nonoverlapping(out.as_ptr() as *const u8, a as *mut u8, 112) }
            0
        }
        // getcwd: files are all found from the shell's directory, shown as "/"
        79 if b >= 2 && process.accessible(a, 2, true) => {
            unsafe { core::ptr::copy_nonoverlapping(b"/\0".as_ptr(), a as *mut u8, 2) }
            2
        }
        // gettimeofday and clock_gettime
        96 if process.accessible(a, 16, true) => {
            unsafe { (a as *mut [u64; 2]).write_unaligned([crate::clock::unix_time(), 0]) }
            0
        }
        228 if process.accessible(b, 16, true) && a <= 7 => {
            let ticks = cpu::ticks();
            let (seconds, nanoseconds) = if a == 0 || a == 5 || a == 8 {
                (crate::clock::unix_time(), ticks % cpu::TIMER_HZ * (1_000_000_000 / cpu::TIMER_HZ))
            } else {
                (ticks / cpu::TIMER_HZ, ticks % cpu::TIMER_HZ * (1_000_000_000 / cpu::TIMER_HZ))
            };
            unsafe { (b as *mut [u64; 2]).write_unaligned([seconds, nanoseconds]) }
            0
        }
        // getrandom: not for cryptography
        318 if b <= 1 << 20 && process.accessible(a, b, true) => {
            let mut done = 0;
            while done < b {
                let chunk = random_bytes::<64>();
                let n = (b - done).min(64) as usize;
                unsafe { core::ptr::copy_nonoverlapping(chunk.as_ptr(), (a + done) as *mut u8, n) }
                done += n as u64;
            }
            b as i64
        }
        // user ids: everything runs as root
        102 | 104 | 107 | 108 => 0,
        110 => 1,
        // set_tid_address and set_robust_list
        218 => {
            task::set_clear_tid(a);
            task::current_tid() as i64
        }
        273 => 0,
        // chmod, fchmod, chown, fchown, lchown, umask, utime, utimes, utimensat, fchmodat: accepted, nothing is kept
        91 | 93 | 95 => 0,
        // by path: the file has to exist (touch creates it when this says it does not)
        90 | 92 | 94 | 132 | 235 => process.exists(a),
        268 | 280 | 261 if b != 0 => process.exists(b),
        280 | 261 | 268 => 0,
        8 => process.seek(a, b, c),
        17 => process.pread(a, b, c, d),
        87 | 263 if number == 87 || a as i32 == -100 => {
            process.change(if number == 87 { a } else { b }, Request::Remove)
        }
        84 => process.change(a, Request::Remove),
        83 => process.change(a, Request::Mkdir),
        258 if a as i32 == -100 => process.change(b, Request::Mkdir),
        82 => process.rename(a, b),
        264 | 316 if a as i32 == -100 && c as i32 == -100 => process.rename(b, d),
        77 => process.truncate(a, b),
        74 | 75 => process.sync_file(a),
        9 => process.mmap(a, b, c, d, e, f),
        24 => {
            task::yield_now();
            0
        }
        // nanosleep, and clock_nanosleep for a relative time
        35 | 230 if number == 35 || b == 0 => {
            let at = if number == 35 { a } else { c };
            if process.accessible(at, 16, false) {
                let [seconds, nanoseconds] = unsafe { (at as *const [u64; 2]).read_unaligned() };
                let ticks =
                    seconds.min(3600) * cpu::TIMER_HZ + nanoseconds.min(999_999_999) / (1_000_000_000 / cpu::TIMER_HZ);
                let until = cpu::ticks() + ticks;
                while cpu::ticks() < until && !process.interrupted() {
                    task::sleep(1);
                }
                if process.interrupted() { EINTR } else { 0 }
            } else {
                EFAULT
            }
        }
        39 => process.id as i64,
        186 => task::current_tid() as i64,
        56 if a & 0x100 == 0 => process.fork(frame, b),
        56 => process.spawn_thread(frame, a, b, c, d, e),
        57 | 58 => process.fork(frame, 0),
        59 => process.exec(frame, a, b),
        61 => process.wait(a, b, c),
        // futex: wait, wake and their bit set forms
        202 => match a_op(b) {
            0 | 9 => process.futex_wait(a, d_val(c), e_timeout(d), b & 127 == 9, b & 256 != 0),
            1 | 10 => process.futex_wake(a, c.min(1 << 20)),
            _ => ENOSYS,
        },
        28 => 0, // madvise
        // the CPUs the program may run on: all of them
        204 if b >= 8 && process.accessible(c, 8, true) => {
            let cpus = task::cpus().len().clamp(1, 64) as u32;
            unsafe { (c as *mut u64).write_unaligned(if cpus == 64 { u64::MAX } else { (1u64 << cpus) - 1 }) }
            8
        }
        // arch_prctl(ARCH_SET_FS): thread local storage
        158 if a == 0x1002 && b < END => {
            task::set_fs_base(b);
            0
        }
        _ => ENOSYS,
    };
    if !free {
        own.unlock();
    }
    cpu::cli();
    frame.saved[14] = result as u64;
    killed_for(Some(process), frame)
}
