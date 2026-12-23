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

mod devfs;
mod elf32;
mod environ;
mod epoll;
mod evdev;
mod events;
mod extra;
mod family;
mod fds;
mod fileops;
mod files;
mod i386;
mod i386_calls;
mod i386_proc;
mod io;
mod jobs;
mod loader;
mod memory;
mod named;
mod pipe;
mod poll;
mod run;
mod sendfile;
mod sigfault;
mod sigframe;
mod signalfd;
mod signals;
mod signals32;
mod socketpair;
mod space;
mod statinfo;
mod stats;
mod syscalls;
mod thread_signals;
mod threads;
mod tty;
mod wait;
mod win16;
mod winapi;

/// The self test of the Windows layer's paths and environment (`selftest`).
pub fn winapi_selftest() -> bool {
    winapi::selftest() && win16::selftest()
}

pub use i386::syscall32;
pub use jobs::{
    answer_background, background_events, background_key, end_all_jobs, end_console_jobs, end_screen_jobs, job_count,
    job_info, job_list, kill_job, next_background_request, start_background, start_interactive, take_finished,
    wake_background,
};
pub use run::run;
use sigfault::exit_code_of;
use signals::killed_for;
pub use space::write_to_restricted;
pub use stats::job_stats;
pub use syscalls::syscall;
pub use tty::{has_foreground, interrupt, kill};

use crate::cpu::Frame;
use crate::mem::LOW_START;
use crate::sync::Lock;
use crate::{console, cpu, mem, phys, println, procfs, task, text};
use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use pipe::{Pipe, PipeEnd};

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
/// The path of the NUL device a Windows program opened: reads end at once, writes go nowhere.
/// The marker of the handle of `\\??\\PIPE\\`, the root that anonymous pipes are made in.
const PIPE_SYSTEM_PATH: &str = "\\Device\\NamedPipe\\";
const NUL_PATH: &str = "\\\\.\\NUL";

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
    /// Where a symbolic link points.
    Link(String),
    /// `length` bytes at an offset (fewer at the end of the file).
    ReadAt(String, u64, usize),
    /// Writes into the file at an offset, which grows if needed.
    WriteAt(String, u64, Vec<u8>),
    /// Cuts the file or extends it with zeros.
    SetLen(String, u64),
    /// Whether two paths name the same place (1 byte, `Files::same_place`).
    Same(String, String),
    /// Copies a file to a name that is not taken.
    Copy(String, String),
    /// May the program change the file at this path? Asked when it opens one for writing (`files/winscope.rs`).
    MayWrite(String),
    /// A request of a Windows program that changes something, with the program's file: refused outside its folders.
    Guarded(String, Box<Request>),
    /// The installation the program runs under, as text (`files/installs.rs`): drive letters, system folder, profile.
    Installation,
}

impl Request {
    /// The paths this request would change (none for one that only reads).
    pub fn changes(&self) -> Vec<&str> {
        match self {
            Request::Store(path, _)
            | Request::Remove(path)
            | Request::Mkdir(path)
            | Request::WriteAt(path, ..)
            | Request::SetLen(path, _)
            | Request::MayWrite(path)
            | Request::Copy(_, path) => alloc::vec![path.as_str()],
            Request::Rename(from, to) => alloc::vec![from.as_str(), to.as_str()],
            _ => Vec::new(),
        }
    }

    /// Every path the request names, to be put somewhere else (`linux`).
    pub fn paths_mut(&mut self) -> Vec<&mut String> {
        match self {
            Request::Load(path)
            | Request::Store(path, _)
            | Request::List(path)
            | Request::Remove(path)
            | Request::Mkdir(path)
            | Request::Stat(path)
            | Request::Link(path)
            | Request::ReadAt(path, ..)
            | Request::WriteAt(path, ..)
            | Request::SetLen(path, _)
            | Request::MayWrite(path) => alloc::vec![path],
            Request::Rename(a, b) | Request::Same(a, b) | Request::Copy(a, b) => alloc::vec![a, b],
            // only Windows programs ask these, and `linux` starts none
            Request::Guarded(..) | Request::Installation => Vec::new(),
        }
    }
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

#[derive(Clone)]
struct OpenFile {
    pipe: Option<PipeEnd>,
    device: Option<evdev::Device>, // an event device (evdev.rs)
    path: String,
    data: Vec<u8>,
    at: Arc<AtomicUsize>, // the position: copies of a handle (dup, fork, a child's) share it
    writing: bool,
    dir: bool,                      // `data` is a listing, read with getdents
    ranged: Option<Arc<AtomicU64>>, // a file not held in memory: its size; reads and writes go to the volume
    special: Option<fds::Special>,  // an eventfd, timerfd, signalfd or epoll descriptor (fds.rs)
}

impl OpenFile {
    fn at(&self) -> usize {
        self.at.load(Ordering::Acquire)
    }

    fn set_at(&self, at: usize) {
        self.at.store(at, Ordering::Release);
    }

    /// The size of a file that is on the volume, not in memory.
    fn size(&self) -> Option<u64> {
        self.ranged.as_ref().map(|s| s.load(Ordering::Acquire))
    }

    /// From here on the file is read and written on the volume.
    fn set_ranged(&mut self, size: u64) {
        self.ranged = Some(Arc::new(AtomicU64::new(size)));
        self.data = Vec::new();
    }

    fn len(&self) -> u64 {
        self.size().unwrap_or(self.data.len() as u64)
    }
}

const PRESENT: u64 = 1;
const WRITABLE: u64 = 2;
const USER: u64 = 4;
const NO_EXECUTE: u64 = 1 << 63;
const HUGE: u64 = 0x80;
// bits of a page table entry that the CPU leaves to software
const ALIAS: u64 = 1 << 9; // the frame belongs to another mapping
const NONE: u64 = 1 << 10; // no rights: present for the kernel only
const RETIRED: u64 = 1 << 11; // released: shows the sink page
const EXACT: u64 = 1 << 52; // the rights were set on purpose and are not widened
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;

pub struct Process {
    root: u64,
    low: bool,                   // the first GiB of its page tables is private (see mem::LOW_START)
    compat_root: u64,            // a 32 or 16 bit program: its own view of its memory (elf32.rs), else 0
    win16: Option<win16::Win16>, // a 16 bit Windows program: its segments
    pages: BTreeSet<u64>,        // everything allocated for it
    space: space::Space,
    next_mapping: u64,
    brk: u64,
    brk_limit: u64,         // where the heap has to end
    map_limit: u64,         // and the mappings the kernel places: below the stack
    gs_base: u64,           // a Windows program's TEB
    windows: bool,          // a Windows program: its system calls are Win32 stubs (winapi.rs)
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
    handlers: [SigAction; 65],        // by signal number
    signal_stack: Option<(u64, u64)>, // sigaltstack: start and size
    cwd: String,                      // chdir: an absolute path, empty until the program changes directory
    name: [u8; 16],                   // prctl PR_SET_NAME
    command: Vec<u8>,                 // /proc/self/cmdline: the arguments, each ended by NUL
    exe: String,                      // /proc/self/exe
    cloexec: BTreeSet<u64>,           // the descriptors that execve closes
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
    tty_off: AtomicU32,                // ISIG, ICANON, ECHO that the program turned off (tty.rs)
    tty_nowait: AtomicBool,            // raw mode with VMIN 0: a read does not wait
    termios: Lock<Option<[u8; 36]>>,   // what the program set with TCSETS, to give it back with TCGETS
    asking: AtomicBool,                // one request at a time, from any process
    family: Lock<Vec<Child>>,          // everything started with fork
    table: Lock<Vec<(u32, Arc<Own>)>>, // every process by id, for kill
    registry: Lock<winapi::Overlay>,   // what Windows programs wrote into the registry (winapi/regoverlay.rs)
    events: Arc<events::Events>,       // press and release events for event devices and console records
    named: Lock<named::Registry>,      // the named pipes of this run (named.rs)
    console: [Arc<AtomicUsize>; 3],    // stand for the terminal at 0, 1 and 2 in an epoll
}

/// What belongs to one process (the first and the ones made by fork).
#[derive(Default)]
struct Own {
    exit_code: AtomicI32,
    busy: AtomicBool,                 // the process is inside a system call: one thread at a time
    exiting: AtomicBool,              // the whole process is ending
    ended: AtomicBool,                // the last thread is gone and the exit code is in place
    live: AtomicU32,                  // threads that have not ended
    suspended: AtomicU32, // a Windows child started with CREATE_SUSPENDED: how often it must be resumed (processes.rs)
    pending: AtomicU64,   // signals sent, not yet delivered (bit n-1 is signal n)
    targets: thread_signals::Targets, // every thread, and the signals sent to one of them
    execing: AtomicU32,   // the thread in `execve`, whose others have to end; 0: none
    threads: Lock<Vec<task::Handle>>, // all but the first
    parent: Weak<Own>,    // who gets SIGCHLD when this process ends (fork)
    child_gone: AtomicU64, // the last child that ended: its id << 32 | exit code
    image: Lock<(u32, String)>, // a Windows program: who started it and its file (winapi/toolhelp.rs)
    pages: AtomicUsize,   // pages of memory it holds (its `pages`), for the task manager
    address: AtomicUsize, // where its `Process` lies: the `process` of its threads in `task::threads`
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
const O_CLOEXEC: u64 = 0o2000000;
const SA_RESETHAND: u64 = 0x8000_0000;
/// Signals that cannot be caught, blocked or ignored: SIGKILL and SIGSTOP.
const UNCATCHABLE: u64 = 1 << 8 | 1 << 18;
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

const EAGAIN: i64 = -11;
const ECHILD: i64 = -10;
const EPIPE: i64 = -32;
const ESRCH: i64 = -3;
const ENOEXEC: i64 = -8;
const EINTR: i64 = -4;
const ETIMEDOUT: i64 = -110;
const THREAD_LIMIT: u32 = 64;

impl Process {
    fn new() -> Result<Box<Process>, &'static str> {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let mut p = Box::new(Process {
            root: 0,
            low: false,
            compat_root: 0,
            win16: None,
            pages: BTreeSet::new(),
            space: space::Space::default(),
            next_mapping: MAPPINGS,
            brk: BRK_BASE,
            brk_limit: BRK_BASE + BRK_LIMIT,
            map_limit: STACK_TOP - STACK_SIZE - PAGE,
            gs_base: 0,
            windows: false,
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
            signal_stack: None,
            cwd: String::new(),
            name: extra::DEFAULT_NAME,
            command: Vec::new(),
            exe: String::new(),
            cloexec: BTreeSet::new(),
        });
        p.root = p.page()?;
        // share the kernel's mappings; without the user bit they stay private
        unsafe {
            core::ptr::copy_nonoverlapping(phys::ptr::<u64>(task::kernel_root()), phys::ptr(p.root), 512);
            if *phys::ptr::<u64>(p.root).add((BASE >> 39) as usize) != 0 {
                return Err("the user window is in use by the kernel");
            }
        }
        Ok(p)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // its `Own` stays in the table for the exit code
        self.own.pages.store(0, Ordering::Relaxed);
        self.own.address.store(0, Ordering::Relaxed);
        for &page in &self.pages {
            unsafe { mem::free_frame(page) }
        }
    }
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

/// A CPU exception in user mode: a Windows program gets it as a structured exception, a Linux program with a handler
/// as a signal (false: the thread goes on there); else it ends the program, not the system (true: the thread has
/// ended).
pub fn fault(frame: &mut Frame, address: u64) -> bool {
    if let Some(ended) = win16::dos_call(frame) {
        return ended;
    }
    let mut code = 139;
    if let Some(p) = current() {
        if !p.windows && p.win16.is_none() {
            code = exit_code_of(frame.vector, frame.error);
        }
        cpu::sti();
        p.own.lock();
        // a page fault below the stack of a Linux program is the stack growing
        let grown = !p.windows && frame.vector == 14 && frame.error & 1 == 0 && p.grow_stack(address);
        let delivered =
            grown || if p.windows { p.deliver_fault(frame, address) } else { p.fault_signal(frame, address) };
        p.own.unlock();
        cpu::cli();
        if grown {
            frame.error = 0; // the way back takes this slot for a flag to clear
        }
        if delivered {
            return false;
        }
    }
    report_stop(frame.vector, frame.error, frame.rip, address);
    end(code);
    true
}

/// What a program that a CPU exception ended says.
fn report_stop(vector: u64, error: u64, rip: u64, address: u64) {
    println!("program stopped: CPU exception {vector}, error {error:x}, RIP {rip:x}, address {address:x}");
    if let Some(place) = current().and_then(|p| p.dll_at(rip)) {
        println!("in {place}");
    }
}

/// Called before returning to user mode: true if the thread was ended instead.
pub fn killed(frame: &mut Frame) -> bool {
    killed_for(current(), frame, Default::default())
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
