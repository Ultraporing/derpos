//! User mode: loads a static 64-bit ELF program into its own address space and
//! serves a first few system calls of the Linux x86-64 ABI.
//!
//! Files are handled whole: `open` reads the file into kernel memory, writing
//! collects it there and `close` stores it. The mounted volume belongs to the
//! thread waiting in `run`, which serves these requests.
//!
//! A program's page tables have nothing of the kernel in the lower half. Programs
//! normally live in a window high up in it and must be position independent; those
//! linked at fixed addresses (ELF type EXEC, most older Linux binaries) run if they
//! fit in `LOW_START..LOW_END`.

mod alarm;
mod archstate;
mod devfs;
mod elf32;
mod environ;
mod epoll;
mod evdev;
mod events;
mod extra;
mod family;
mod fds;
mod filemap;
mod fileops;
mod files;
mod fsave;
mod held;
mod i386;
mod i386_calls;
mod i386_proc;
mod i386_sock;
mod io;
mod jobs;
mod loader;
mod maphint;
mod memory;
mod named;
mod native;
mod perf;
mod pipe;
mod poll;
mod procdir;
mod request;
mod run;
mod sendfile;
mod sigfault;
mod sigframe;
mod signalfd;
mod signals;
mod signals32;
mod sock;
mod socketpair;
mod space;
mod statfs;
mod statinfo;
mod stats;
mod syscalls;
mod thread_signals;
mod threads;
mod tty;
mod wait;
mod win16;
mod win32;
mod winapi;

/// The self test of the Windows layer's paths and environment (`selftest`).
pub fn winapi_selftest() -> bool {
    winapi::selftest() && win16::selftest()
}

pub use i386::syscall32;
pub use jobs::{
    answer_background, background_events, background_key, end_all_jobs, end_console_jobs, end_screen_jobs, job_count,
    job_info, job_list, job_running, kill_job, next_background_request, start_background, start_interactive,
    take_finished, wake_background,
};
pub use native::{ABI as NATIVE_ABI, Results, accept as accept_native, mark as native_mark, report_name};
pub use request::{NOT_OF_SYSTEM, Request, Response, encode_listing};
pub use run::{run, run_checked};
use sigfault::exit_code_of;
use signals::killed_for;
pub use space::{user_page, write_to_restricted};
pub use statfs::encode_space;
pub use stats::job_stats;
pub use syscalls::syscall;
pub use tty::{has_foreground, interrupt, kill};

use crate::cpu::Frame;
use crate::sync::Lock;
use crate::{console, cpu, mem, phys, println, procfs, task, text, usercopy};
use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use pipe::{Pipe, PipeEnd};

const PAGE: u64 = 4096;
/// Where programs that are not position independent may lie: below lies the guard against null pointers, and the
/// end is what one page directory reaches.
const LOW_START: u64 = 0x20_0000;
const LOW_END: u64 = 1 << 30;

/// For `limits check`: a new program takes `bytes` of memory, which is given back when it goes. Returns the bytes; the
/// frames and tables may cost a sixteenth more, not twice as much.
pub fn memory_check(bytes: u64) -> Result<u64, &'static str> {
    let mut program = Process::new()?;
    let before = mem::stats().0;
    let pages = (bytes / PAGE).max(1);
    let start = program.allocate(pages, 1, 3).ok_or("refused")?;
    let taken = (before - mem::stats().0) as u64;
    if program.translate(start + (pages - 1) * PAGE, true).is_none() {
        return Err("the last page is not there");
    }
    if taken > pages * PAGE + pages * PAGE / 16 + (1 << 20) {
        return Err("a page costs more than a page");
    }
    Ok(pages * PAGE)
}

/// For the `security` command: a new program's page tables have nothing in the lower half, where the identity map was.
pub fn starts_without_identity_map() -> Option<bool> {
    Process::new().ok().map(|p| crate::paging::lower_half_empty(p.root))
}

/// Whether the range lies where programs have memory at all (the window of any program, or the fixed range of those
/// that are not position independent): the least `usercopy` asks of an address. Whether the pages are there is
/// `Process::accessible`'s to say.
pub fn user_range(address: u64, length: u64) -> bool {
    let Some(end) = address.checked_add(length) else { return false };
    address >= BASE && end <= END || address >= LOW_START && end <= LOW_END
}
/// The user window: 256 GiB in PML4 slot 255 (a 32 bit program has the first 4 GiB of it).
const BASE: u64 = 0x7F80_0000_0000;
const END: u64 = BASE + (256 << 30);
const IMAGE: u64 = BASE + 0x40_0000;
const BRK_BASE: u64 = BASE + (4 << 30);
const MAPPINGS: u64 = BASE + (64 << 30);
const BRK_LIMIT: u64 = MAPPINGS - BRK_BASE;
/// Where the dynamic linker lies, from the program's base (past the program's own 128 MiB at most).
const INTERPRETER: u64 = 0x8000_0000;
const STACK_TOP: u64 = END - PAGE;
const STACK_SIZE: u64 = 256 * 1024;

/// Files up to this size are held in memory while open (read whole, written back at close); bigger ones are
/// opened by range: every read and write goes to the volume at its offset, so there is no size limit.
const FILE_LIMIT: usize = 1 << 20;
const PIPE_SIZE: usize = 64 * 1024;
/// The path of the NUL device a Windows program opened: reads end at once, writes go nowhere.
/// The marker of the handle of `\\??\\PIPE\\`, the root that anonymous pipes are made in.
const PIPE_SYSTEM_PATH: &str = "\\Device\\NamedPipe\\";
const NUL_PATH: &str = "\\\\.\\NUL";
/// No path a program can open: see `OpenFile::no_handle`.
const NO_HANDLE_PATH: &str = "\0none";

#[derive(Clone)]
struct OpenFile {
    pipe: Option<PipeEnd>,
    device: Option<evdev::Device>, // an event device (evdev.rs)
    path: String,
    /// Shared by copies of the descriptor until one of them changes it (`Process::buffer`).
    data: Arc<Vec<u8>>,
    at: Arc<AtomicUsize>, // the position: copies of a handle (dup, fork, a child's) share it
    writing: bool,
    dir: bool,                      // `data` is a listing, read with getdents
    ranged: Option<Arc<AtomicU64>>, // a file not held in memory: its size; reads and writes go to the volume
    special: Option<fds::Special>,  // an eventfd, timerfd, signalfd or epoll descriptor (fds.rs)
}

impl OpenFile {
    /// Stands in `stdio` for a standard handle a Windows program was started without: neither a file nor the terminal.
    fn no_handle() -> OpenFile {
        let (path, data, at) = (NO_HANDLE_PATH.into(), Arc::default(), Arc::default());
        let (pipe, device, ranged, special) = (None, None, None, None);
        OpenFile { pipe, device, path, data, at, writing: false, dir: false, ranged, special }
    }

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
        self.data = Arc::default();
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
const KEY: u64 = 0xF << 59; // the protection key (the CPU ignores it without CR4.PKE)
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;

pub struct Process {
    root: u64,
    low: bool,                   // it has memory in `LOW_START..LOW_END`
    native: bool,                // it carries the DerpOS mark (native.rs)
    compat_root: u64,            // a 32 or 16 bit program: its own view of its memory (elf32.rs), else 0
    win16: Option<win16::Win16>, // a 16 bit Windows program: its segments
    win32: Option<win32::Win32>, // a 32 bit Windows program: its imports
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
    handlers: [SigAction; 65],           // by signal number
    keys: u16,                           // the protection keys it has allocated
    signal_stack: Option<(u64, u64)>,    // sigaltstack: start and size
    cwd: String,                         // chdir: an absolute path, empty until the program changes directory
    name: [u8; 16],                      // prctl PR_SET_NAME
    command: Vec<u8>,                    // /proc/self/cmdline: the arguments, each ended by NUL
    exe: String,                         // /proc/self/exe
    cloexec: BTreeSet<u64>,              // the descriptors that execve closes
    perf_mapped: Vec<Arc<perf::PerfFd>>, // events whose metadata page is mapped
    passed: Option<sock::Passed>, // the descriptors the last read of a socket brought, until `recvmsg` takes them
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
    starting: AtomicUsize,             // Windows children on their way into `family` (winapi/processes.rs)
    table: Lock<Vec<(u32, Arc<Own>)>>, // every process by id, for kill
    registry: Lock<winapi::Overlay>,   // what Windows programs wrote into the registry (winapi/regoverlay.rs)
    events: Arc<events::Events>,       // press and release events for event devices and console records
    named: Lock<named::Registry>,      // the named pipes of this run (named.rs)
    unix: sock::Registry,              // the named Unix sockets of this run (sock/unix.rs)
    loopback: sock::Table,             // the ports of this run's loopback (sock/loopback.rs)
    inet: Arc<sock::Count>,            // how many internet sockets this run holds
    console: [Arc<AtomicUsize>; 3],    // stand for the terminal at 0, 1 and 2 in an epoll
    results: Lock<Results>,            // what a native program's tests reported (native.rs)
}

/// What belongs to one process (the first and the ones made by fork).
#[derive(Default)]
struct Own {
    exit_code: AtomicI32,
    busy: AtomicBool,                 // the process is inside a system call: one thread at a time
    exiting: AtomicBool,              // the whole process is ending
    ended: AtomicBool,                // the last thread is gone and the exit code is in place
    live: AtomicU32,                  // threads that have not ended
    first: AtomicU32,                 // the thread id of the first one
    suspended: AtomicU32, // a Windows child started with CREATE_SUSPENDED: how often it must be resumed (processes.rs)
    pending: AtomicU64,   // signals sent, not yet delivered (bit n-1 is signal n)
    targets: thread_signals::Targets, // every thread, and the signals sent to one of them
    execing: AtomicU32,   // the thread in `execve`, whose others have to end; 0: none
    threads: Lock<Vec<task::Handle>>, // all but the first
    parent: Weak<Own>,    // who gets SIGCHLD when this process ends (fork)
    child_gone: AtomicU64, // the last child that ended: its id << 32 | exit code
    alarm: AtomicU64,     // the tick at which SIGALRM is due, 0: none (alarm.rs)
    alarm_interval: AtomicU64,
    image: Lock<(u32, String)>, // a Windows program: who started it and its file (winapi/toolhelp.rs)
    pages: AtomicUsize,         // pages of memory it holds (its `pages`), for the task manager
    address: AtomicUsize,       // where its `Process` lies: the `process` of its threads in `task::threads`
    about: Lock<procdir::About>, // for /proc (procdir.rs)
}

/// What `rt_sigaction` sets: the layout of the kernel's struct sigaction.
#[derive(Clone, Copy, Default)]
struct SigAction {
    handler: u64, // 0 default, 1 ignore, else the function
    flags: u64,
    restorer: u64,
    mask: u64,
}

// SAFETY: four integers
unsafe impl usercopy::Plain for SigAction {}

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

const EROFS: i64 = -30;
const EAGAIN: i64 = -11;
const ECHILD: i64 = -10;
const EPIPE: i64 = -32;
const ESRCH: i64 = -3;
const ENOEXEC: i64 = -8;
const EINTR: i64 = -4;
const ETIMEDOUT: i64 = -110;

impl Process {
    fn new() -> Result<Box<Process>, &'static str> {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let mut p = Box::new(Process {
            root: 0,
            low: false,
            native: false,
            compat_root: 0,
            win16: None,
            win32: None,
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
            keys: 0,
            signal_stack: None,
            cwd: String::new(),
            name: extra::DEFAULT_NAME,
            command: Vec::new(),
            exe: String::new(),
            cloexec: BTreeSet::new(),
            passed: None,
            perf_mapped: Vec::new(),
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
        // a program that ends: its thread just goes (a suspended one comes here without having run an instruction)
        if (p.own.exiting.load(Ordering::Acquire) || p.shared.kill.load(Ordering::Acquire)) && killed(frame) {
            return true;
        }
        if frame.vector == 14 {
            crate::task::count_fault();
        }
        if frame.vector == 1 && !p.windows && p.win16.is_none() {
            let mut ended = false;
            cpu::sti();
            p.own.lock();
            let taken = p.perf_breakpoint(frame, &mut ended);
            p.own.unlock();
            cpu::cli();
            if ended {
                end(128 + 5);
                return true;
            }
            if taken {
                return killed(frame);
            }
        }
        if !p.windows && p.win16.is_none() {
            code = exit_code_of(frame.vector, frame.error);
        }
        cpu::sti();
        p.own.lock();
        // a page fault below the stack of a Linux program is the stack growing
        let grown = !p.windows && frame.vector == 14 && frame.error & 1 == 0 && p.grow_stack(address);
        let delivered = grown
            || if p.win32.is_some() {
                p.deliver_fault32(frame, address)
            } else if p.windows {
                p.deliver_fault(frame, address)
            } else {
                p.fault_signal(frame, address)
            };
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
