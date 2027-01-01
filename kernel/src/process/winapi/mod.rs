//! Windows programs (PE32+ executables, x86-64) and a small part of the Win32 API.
//!
//! The loader maps the image, applies the base relocations and points every import at a
//! 16 byte stub in the program's window. A stub puts the function's number in `eax` and runs
//! `syscall`; `Process`'s system call entry sends such a process here instead of to the
//! Linux calls. Win32 functions are implemented on top of the Linux style file and memory
//! calls of `process/mod.rs` (this is a child module of it). A function that is not implemented
//! ends the program with a message naming it when the program calls it.

use super::*;

/// Where the import stubs lie, from the program's image base.
pub(super) const STUBS: u64 = 0xD000_0000;
/// Stubs that are machine code (the calls of DllMain) lie after the 16 byte system call stubs.
const NATIVE: u64 = STUBS + SLOTS * 16;
/// Different imported functions a program and its DLLs may have; only a bound against hostile files.
const SLOTS: u64 = 16384;
/// A handle is the file descriptor plus this, so that no handle is 0.
const HANDLE_BASE: u64 = 0x100;
const INVALID_HANDLE: i64 = -1;
/// Where the thread environment block, the process block, scratch data and thread local storage lie.
pub(super) const WIN_AREA: u64 = BASE + 0x1_0000;
const SCRATCH: u64 = WIN_AREA + 0x2000;
const TLS_ARRAY: u64 = WIN_AREA + 0x3000;
const HEAP_CHUNK: u64 = 1 << 20;

/// What a Windows program's process keeps besides the common fields.
#[derive(Default)]
pub(super) struct State {
    stubs: alloc::collections::BTreeMap<String, u64>, // by name: thousands of imports must not search a list each
    slots: u64,
    natives: u64,
    stacks: Vec<core::ops::Range<u64>>, // of the threads the program made; the first one's place is fixed (faults.rs)
    thread_blocks: Vec<(u64, u64)>,     // environment block and stack start of each, released when it ends
    heap_cur: u64,
    heap_end: u64,
    modules: Vec<String>,
    dlls: Vec<Dll>,
    next_dll: u64,
    classes: Vec<(String, u64, Option<u32>)>, // window classes: lower case name, window procedure, background
    bitmaps: Vec<Option<memdc::Bitmap>>,      // GDI bitmaps (memdc.rs)
    bitmap_pixels: usize,
    dib_bytes: u64,                  // DIB section memory that is mapped
    objects: Vec<(u8, Option<u32>)>, // GDI brushes (1) and pens (2) with their color; None is the null object
    hives: Vec<(String, Vec<u8>)>,   // registry hive files read so far
    hives_missing: Vec<String>,
    keys: Vec<Option<String>>, // open registry keys by their paths (registry.rs)
    snapshots: Vec<Option<toolhelp::Snapshot>>,
    jobs: Vec<jobobj::Job>,
    assemblies: Vec<sidebyside::Assembly>, // what the manifest asks for (sidebyside.rs)
    init: Vec<dllcalls::Notify>,           // TLS callbacks and DllMain of the modules just loaded, not called yet
    started: Vec<dllcalls::Notify>,        // those that were attached, in that order (dllcalls.rs)
    quiet: Vec<u64>,                       // modules that want no thread notifications
    loading: Vec<u64>,                     // the DLLs being mapped: what they import, they need
    starting: bool,                        // the DLLs that came with the program are being attached
    late_errors: Vec<(u32, u32)>,          // thread and the last error to set when its attach calls are done
    ending: Vec<u32>,                      // threads whose thread detach calls run
    exiting: bool,                         // the process detach calls run
    program: String,                       // the program's file, as the shell named it
    identity: Option<String>,              // of a child: the program whose write rights and layer it has
    write_warned: bool,                    // a refused write was reported (writeguard.rs)
    search: dllsearch::Search,             // where DLLs are looked for (dllsearch.rs)
    folder: String,                        // where the program lies, with its separator ("" for the current folder)
    absent: Vec<String>,                   // modules that are not files (system DLLs), so that they are asked for once
    tls_modules: Vec<(Vec<u8>, u64)>,      // each module's thread local storage: the data and the whole length (tls.rs)
    tls_arrays: Vec<u64>,                  // the arrays of the threads, for modules loaded later
    tls_slots: u64,
    install: Option<paths::Install>, // the Windows installation the program belongs to, asked for when first needed
    finds: Vec<Option<find::Find>>,  // open FindFirstFile searches
    waitable: sync::Objects,         // events, semaphores, mutexes, threads
    memory: memapi::Regions,
    mappings: mapping::Mappings,
    pool: pool::Pool,                   // the thread pool: work, timers, waits and the workers
    env: Option<Vec<(String, String)>>, // the environment variables, from the installation until the program changes them
    env_block: u64,                     // the block GetEnvironmentStrings gave, 0 after the variables changed
    cwd: Option<String>,                // the current folder as a Windows path, None until one is set (environ.rs)
    pub(super) inherit: u64,            // the open files a child gets, bit 0 is descriptor 3 (pipes.rs)
    priority_class: u32,                // SetPriorityClass: 0 is the normal class (sysinfo.rs)
    wsa: winsock::Wsa,                  // Winsock (winsock/)
    pub(super) more_data: bool,         // the last pipe read took part of a message (namedpipes.rs)
    cursor_count: i32,                  // ShowCursor's display counter (user32x.rs)
    clipboard_open: bool,
    clipboard_copies: [(u64, u64); 2], // address and room of what GetClipboardData gave, narrow and wide
    key_mods: u8,                      // Shift, Ctrl and Alt of the last key message the program took
    focus_window: u32,                 // the window of that message or of `SetFocus`, for `GetFocus`
    notify: notifycalls::Ring,         // the structures of WM_NOTIFY (notifycalls.rs)
    monitor_rect: u64,                 // the RECT EnumDisplayMonitors passes, made when first needed
    ov: overlapped::Overlapped,        // overlapped I/O waiting for its end (overlapped.rs)
    waves: waveout::Waves,             // open sound devices (waveout.rs)
    audio: Option<crate::hda::Stream>, // dsound.dll's channel of the mixer (derpaudio.rs)
    thread_messages: threadmsg::Queue, // PostThreadMessage, PostQuitMessage (threadmsg.rs)
}

impl State {
    /// Was the socket closed that the calling thread waits for?
    pub(in crate::process) fn wait_closed(&self) -> bool {
        self.wsa.cancelled(crate::task::current_tid())
    }

    /// The program ends: its sound devices close.
    pub(in crate::process) fn end_sound(&mut self) {
        self.waves = Default::default();
        self.audio = None;
    }
}

/// How a DLL's file is fetched while the program is being loaded (the file server is not running then); None: ask for it.
type Fetch<'a> = Option<&'a mut dyn FnMut(&str) -> Option<Vec<u8>>>;

/// A DLL loaded from a file: its name without folder and extension, where it lies and its exported functions.
pub(super) struct Dll {
    stem: String,
    base: u64,
    path: String,                     // the file, as the file server knows it
    size: u64,                        // of the image
    exports: Vec<(String, u64)>,      // sorted by name
    names: usize,                     // bytes of their names
    directory: core::ops::Range<u64>, // the export directory: an export in it is a forwarder
    look: dllsearch::Look,            // how it was looked for: its forwarders load from the same places
    refs: u32,                        // LoadLibrary calls not yet matched by FreeLibrary
    pinned: bool,                     // loaded with the program, or DerpOS's own: it never goes
    needs: Vec<u64>,                  // the DLLs it imports from
}

mod apc;
mod apimore;
mod apinames;
mod blit;
mod clipboard;
mod cmdline;
mod commoncontrols;
mod completion;
mod coninput;
mod controls;
mod crtsup;
mod derpaudio;
mod devices;
mod dialogkeys;
mod dib;
mod dll;
mod dllcalls;
mod dllsearch;
mod environ;
pub(in crate::process) mod extended;
pub(in crate::process) mod faults;
mod fileops;
mod files;
mod find;
mod formatmsg;
mod gdi;
mod ioops;
mod jobobj;
mod layouts;
mod legacypool;
mod listcalls;
mod locale;
mod mapping;
mod memapi;
mod memdc;
mod menus;
pub(super) mod modulenames;
mod msgbox;
mod multimedia;
mod namedpipes;
mod notifycalls;
mod ntpipes;
pub(super) mod ordinals;
mod ovblock;
mod overlapped;
mod pathinfo;
pub(super) mod paths;
mod pe;
mod pecheck;
mod pipecalls;
mod pipes;
mod pool;
mod poolapi;
mod procattr;
mod processes;
mod scrollcalls;
mod tabcalls;
mod windowextra;
pub(super) use processes::{Launch, Started};
mod registry;
mod regoverlay;
mod regwrite;
mod runtime;
mod sidebyside;
mod sync;
mod sysinfo;
mod sysmisc;
mod system;
mod tables;
mod threadcontext;
mod threadmsg;
mod threadobj;
mod threads;
pub(super) use threads::stack_reserve;
mod timeapi;
mod timers;
mod tls;
mod tokens;
mod toolhelp;
mod user32x;
mod usermem;
mod wavefmt;
mod waveout;
mod wavequeue;
mod waveservice;
mod width;
mod wildcard;
mod window;
mod winpos;
mod winsock;
mod writeguard;

use apimore::MORE_API;
use apinames::*;
use modulenames::*;
use overlapped::FLAG_OVERLAPPED;
use pecheck::{IMPORT_DLLS, IMPORT_LIMIT};
pub(super) use regoverlay::Overlay;
use tables::*;

enum Done {
    Return(u64),
    /// Continue in user mode at this address with this stack and rcx (DllMain(module, 1, 0)).
    Enter(u64, u64, [u64; 4]),
    /// Return to the caller with this result after the stack was rewound to this address.
    Unwind(u64, u64),
    Exit(i32),
    ThreadExit(i32),
    /// Not a function of the group asked: the next group is tried.
    Next,
}

/// A system call of a Windows program: `rax` is the function, the arguments are in r10 (rcx), rdx, r8 and r9.
pub(super) fn dispatch(process: &mut Process, own: &Own, frame: &mut Frame) -> bool {
    let id = frame.saved[14];
    let args = [frame.saved[5], frame.saved[11], frame.saved[7], frame.saved[6]];
    cpu::sti();
    let free = FREE.contains(&api_name(id));
    if !free {
        own.lock();
    }
    let done = call(process, frame.rsp, id, args);
    let unlock = || {
        if !free {
            own.unlock()
        }
    };
    match done {
        Done::Exit(code) | Done::ThreadExit(code) => {
            // ending a thread changes the process: take the lock that a waiting function ran without
            if free {
                own.lock();
            }
            if matches!(done, Done::ThreadExit(_)) {
                // before the handle is signalled: who waited for the thread finds its windows gone
                crate::gui::native::close_thread(process.id as u32, crate::task::current_tid());
                process.thread_ends(code as u32);
                process.release_thread_memory();
            }
            // all 32 bits: GetExitCodeProcess gives them back
            process.thread_exit(matches!(done, Done::Exit(_)), code);
            own.unlock();
            cpu::cli();
            task::exit_user();
            true
        }
        Done::Enter(rip, rsp, args) => {
            unlock();
            cpu::cli();
            frame.rip = rip;
            frame.rsp = rsp;
            frame.vector = 0x81; // not a plain syscall return: sysret would overwrite rcx
            (frame.saved[12], frame.saved[11], frame.saved[7], frame.saved[6]) = (args[0], args[1], args[2], args[3]);
            killed_for(Some(process), frame, Default::default())
        }
        Done::Unwind(value, rsp) => {
            unlock();
            cpu::cli();
            frame.rsp = rsp;
            frame.saved[14] = value;
            killed_for(Some(process), frame, Default::default())
        }
        Done::Next => unreachable!("`call` answers every function"),
        Done::Return(value) => {
            unlock();
            cpu::cli();
            frame.saved[14] = value;
            killed_for(Some(process), frame, Default::default())
        }
    }
}

/// Windows of programs have handles from here (the id is added); device contexts and GDI objects have their own ranges.
const WND_BASE: u64 = 0x200_0000;
const DC_BASE: u64 = 0x6000_0000;
const OBJECT_BASE: u64 = 0x7100_0000;
/// How many window classes and GDI objects a program may make: it decides the number, the kernel holds the list.
const KEPT_CLASSES: usize = 1024;
const KEPT_OBJECTS: usize = 16 * 1024;

fn a_stack(p: &mut Process, rsp: u64, n: u64) -> i32 {
    p.stack_argument(rsp, n) as i32
}

/// A program reaches its own windows only: handles are easy to guess.
fn own(owner: u32, id: u64) -> Option<u32> {
    let id = u32::try_from(id).ok()?;
    (crate::gui::native::owner(id) == Some(owner)).then_some(id)
}

fn window_of(p: &Process, handle: u64) -> Option<u32> {
    // a memory device context is no window, even when its id is passed as a window handle
    own(p.id, handle.checked_sub(WND_BASE)?).filter(|&id| !crate::gui::native::is_hidden(id))
}

fn context_of(p: &Process, handle: u64) -> Option<u32> {
    own(p.id, handle.checked_sub(DC_BASE)?)
}

/// The handle of a control in a window of the program.
fn control_of(p: &Process, handle: u64) -> Option<u64> {
    let index = handle.checked_sub(crate::gui::native::CHILD_BASE).filter(|_| handle < DC_BASE)?;
    own(p.id, index / 256).map(|_| handle)
}

/// COLORREF (0x00BBGGRR) to 0xRRGGBB.
fn rgb(color: u32) -> u32 {
    (color & 0xFF) << 16 | (color & 0xFF00) | (color >> 16 & 0xFF)
}

/// System colors by index (COLOR_WINDOW and so on) as 0xRRGGBB.
fn system_color(index: u32) -> u32 {
    match index {
        1 => 0x2A5A7A,
        5 | 4 => 0xFFFFFF,
        8 | 18 => 0x000000,
        2 => 0x1C3F94,
        15 | 22 | 3 => 0xC0C0C0,
        _ => 0xE0E0E0,
    }
}

/// The time in ticks at which a wait of `milliseconds` ends; None for INFINITE.
fn deadline_in(milliseconds: u64) -> Option<u64> {
    let ms = milliseconds & 0xFFFF_FFFF;
    // rounded up: a wait shorter than a tick must not turn into none
    (ms != 0xFFFF_FFFF).then(|| cpu::ticks() + (ms.min(1 << 30) * cpu::TIMER_HZ).div_ceil(1000))
}

/// Is `name` the path of the installed Windows' own `dsound.dll`? Its place is taken by DerpOS's.
pub(super) fn installed_dsound(name: &str) -> bool {
    let name = name.replace('/', "\\").to_ascii_lowercase();
    let name = name.strip_prefix("\\\\?\\").unwrap_or(&name);
    let Some((folder, file)) = name.rsplit_once('\\') else { return false };
    let system = matches!(folder.get(1..), Some(":\\windows\\system32" | ":\\windows\\syswow64"));
    system && matches!(file, "dsound.dll" | "dsound")
}

/// The groups of Win32 functions, each a file.
const GROUPS: [fn(&mut Process, u64, &str, [u64; 4]) -> Done; 59] = [
    runtime::call,
    sync::call,
    timers::call,
    processes::call,
    pipes::call,
    namedpipes::call,
    pipecalls::call,
    overlapped::call,
    completion::call,
    apc::call,
    ntpipes::call,
    procattr::call,
    threadobj::call,
    threadcontext::call,
    memapi::call,
    mapping::call,
    poolapi::call,
    legacypool::call,
    pathinfo::call,
    formatmsg::call,
    timeapi::call,
    locale::call,
    toolhelp::call,
    tokens::call,
    jobobj::call,
    regwrite::call,
    files::call,
    fileops::call,
    find::call,
    coninput::call,
    winpos::call,
    msgbox::call,
    menus::call,
    dialogkeys::call,
    controls::call,
    commoncontrols::call,
    scrollcalls::call,
    window::call,
    dib::call,
    memdc::call,
    gdi::call,
    threads::call,
    registry::call,
    dll::call,
    dllcalls::call,
    dllsearch::call,
    system::call,
    crtsup::call,
    sysinfo::call,
    sysmisc::call,
    winsock::call,
    waveout::call,
    waveservice::call,
    derpaudio::call,
    threadmsg::call,
    multimedia::call,
    devices::call,
    user32x::call,
    clipboard::call,
];

/// The function of a stub number: `API`, then `MORE_API`.
fn api_name(id: u64) -> &'static str {
    API.iter().chain(MORE_API).nth(id as usize).copied().unwrap_or("")
}

fn call(p: &mut Process, rsp: u64, id: u64, a: [u64; 4]) -> Done {
    if id >= UNKNOWN {
        let name = p.win_names.get((id - UNKNOWN) as usize).cloned().unwrap_or_default();
        console::print_for(p.output_terminal, &alloc::format!("\nthe Windows function {name} is not implemented\n"));
        return Done::Exit(127);
    }
    let name = api_name(id);
    p.poll_overlapped(false);
    for group in GROUPS {
        let done = group(p, rsp, name, a);
        if !matches!(done, Done::Next) {
            return done;
        }
    }
    console::print_for(p.output_terminal, &alloc::format!("\nthe Windows function {name} has no code\n"));
    Done::Exit(127)
}

/// The parts of the Windows layer that can be checked without a program (`selftest`).
pub(super) fn selftest() -> bool {
    paths::selftest()
        && cmdline::selftest()
        && sysinfo::selftest()
        && winsock::selftest()
        && dllsearch::selftest()
        && faults::selftest()
        && dllcalls::selftest()
        && wavefmt::selftest()
        && wavequeue::selftest()
        && msgbox::selftest()
        && crate::gui::native_dialog::selftest()
        && sidebyside::selftest()
        && regoverlay::selftest()
        && tokens::selftest()
}

/// A function of this layer for a 32 bit program (`win32`), its pointers already those of the kernel and its fifth
/// and later arguments below `rsp`. Ok is the result, Err the exit code of a program that ends. Functions that call
/// back into the program do not do so from here: `call_chain` lists the calls for the program's stubs (`win32`). Any
/// other way of going on in the program is not offered to 32 bit programs.
pub(super) fn call32(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Result<u64, i32> {
    for group in GROUPS {
        match group(p, rsp, name, a) {
            Done::Next => {}
            Done::Return(value) => return Ok(value),
            Done::Exit(code) | Done::ThreadExit(code) => return Err(code),
            Done::Enter(..) | Done::Unwind(..) => break,
        }
    }
    console::print_for(p.output_terminal, &alloc::format!("\nthe Windows function {name} has no 32-bit code\n"));
    Err(127)
}
