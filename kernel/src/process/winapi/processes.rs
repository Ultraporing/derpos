//! Child processes: `CreateProcess`, `OpenProcess`, their exit codes and ending them.
//!
//! A child is a process of the same job, as `fork` makes one: it shares the file server, the terminal and Ctrl+C.
//! It starts with its own memory and only the handles marked for inheritance, at the same values. A process handle is
//! a waitable object (`sync.rs`) that holds the process id.

use super::*;
use crate::process::win32;
use alloc::boxed::Box;
use alloc::format;
use core::sync::atomic::Ordering;
use sync::{COUNT, PROCESS, STILL_ACTIVE};

/// Children of one job that run at the same time.
const RUNNING: usize = 16;
/// All processes a job may ever start: their exit codes are kept.
const STARTED: usize = 4096;
/// The command line in bytes; `command_line` (loader.rs) keeps no more.
const LINE: usize = 1000;
const CURRENT_PROCESS: u64 = u64::MAX;
const CREATE_SUSPENDED: u64 = 4;
const CREATE_UNICODE_ENVIRONMENT: u64 = 0x400;
const USE_STD_HANDLES: u32 = 0x100;

/// What `CreateProcess` asks for, as both kinds of programs give it. `application`, `line`, `environment` and
/// `folder` are addresses in the program's memory (0: not given), the texts as `wide` says.
pub(in crate::process) struct Launch {
    pub application: u64,
    pub line: u64,
    pub inherit: bool,
    pub flags: u64,
    pub environment: u64,
    pub folder: u64,
    pub wide: bool,
    /// Standard input, output and error of `STARTF_USESTDHANDLES`.
    pub std: Option<[u64; 3]>,
    /// The only handles to pass on (`STARTUPINFOEX`).
    pub handles: Option<Vec<u64>>,
}

/// What `CreateProcess` gives back: the handles and ids of the process and its first thread.
pub(in crate::process) struct Started {
    pub process: u64,
    pub thread: u64,
    pub id: u32,
    pub tid: u32,
}

/// A child's place among those of the run while it is loaded; given back when the child is in the family or is not
/// started after all.
struct Place(Arc<Shared>);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.starting.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Where the first thread of a child starts.
enum First {
    Bits64 { entry: u64, stack: u64 },
    Bits32(win32::Start),
}

impl Child {
    /// Are all its threads gone, so that its memory can be freed?
    fn finished(&self) -> bool {
        self.handle.finished() && self.own.threads.lock().iter().all(|h| h.finished())
    }
}

impl Process {
    fn own_of(&self, id: u32) -> Option<Arc<Own>> {
        if id == self.id {
            return Some(self.own.clone());
        }
        self.shared.table.lock().iter().find(|(i, _)| *i == id).map(|(_, own)| own.clone())
    }

    /// Has the process ended, with its exit code in place? A child is over when its threads are gone, not when the
    /// last one is counted down: the code is stored after that.
    pub(super) fn process_ended(&self, id: u32) -> bool {
        let child = self.shared.family.lock().iter().find(|c| c.id == id).map(Child::finished);
        child.unwrap_or_else(|| self.own_of(id).is_none_or(|own| own.ended.load(Ordering::Acquire)))
    }

    fn exit_code_of(&self, id: u32) -> u32 {
        match self.own_of(id) {
            Some(own) if self.process_ended(id) => own.exit_code.load(Ordering::Acquire) as u32,
            _ => STILL_ACTIVE,
        }
    }

    /// The process id behind a process handle.
    pub(super) fn process_handle(&mut self, handle: u64) -> Option<u32> {
        if handle == CURRENT_PROCESS {
            return Some(self.id);
        }
        (self.object_kind(handle) == Some(PROCESS)).then(|| self.word(handle, COUNT).load(Ordering::Acquire))
    }

    /// Frees the memory of the children that are over and takes a place for another, if there is one. The place is
    /// counted at once: other processes of the program start theirs while this one is being loaded.
    fn reserve_child(&mut self) -> Option<Place> {
        let (over, free) = {
            let mut family = self.shared.family.lock();
            let (over, running): (Vec<Child>, Vec<Child>) =
                core::mem::take(&mut *family).into_iter().partition(|c| c.finished() && c.process.windows);
            *family = running;
            let starting = self.shared.starting.load(Ordering::Acquire);
            let free = family.len() + starting < RUNNING && self.shared.table.lock().len() + starting < STARTED;
            if free {
                self.shared.starting.fetch_add(1, Ordering::AcqRel);
            }
            (over, free)
        };
        drop(over);
        free.then(|| Place(self.shared.clone()))
    }

    /// The program's file: `name` as given, or looked for beside this program and then in the current folder.
    fn program_file(&mut self, name: &str, search: bool) -> Option<(String, Vec<u8>)> {
        let mut name = String::from(name);
        if search && !name.rsplit(['/', '\\']).next().unwrap_or("").contains('.') {
            name.push_str(".exe");
        }
        // beside this program first (an empty folder is the shell's: where the program was started from), then the
        // current folder the program has set, as Windows searches
        let bare = search && !name.contains(['/', '\\', ':']);
        let beside = bare.then(|| format!("{}{name}", self.winx.folder));
        let mut tried = Vec::new();
        for (candidate, own) in beside.into_iter().map(|b| (b, true)).chain([(name, false)]) {
            let path = if own { self.dos_path(&candidate, true) } else { self.user_path(&candidate, true) };
            if tried.contains(&path) {
                continue;
            }
            if let Ok(file) = self.ask(Request::Load(path.clone())) {
                return Some((path, file));
            }
            tried.push(path);
        }
        None
    }

    /// A program named without quotes may have spaces in its path: every longer start of the line is tried, as
    /// Windows does.
    fn unquoted_program(&mut self, line: &str) -> Option<(String, Vec<u8>)> {
        let ends = line.match_indices(' ').map(|(i, _)| i).chain([line.len()]);
        ends.take(8).find_map(|end| self.program_file(&line[..end], true))
    }

    /// The handles of the child: the inheritable ones at the same values, and its standard input, output and error.
    fn pass_handles(&mut self, child: &mut Process, launch: &Launch) -> bool {
        // with a handle list in STARTUPINFOEX only those handles are passed on
        let only = launch.handles.as_deref();
        let passed = |p: &Process, d: u64| p.inherits(d) && only.is_none_or(|list| list.contains(&(d + HANDLE_BASE)));
        if launch.inherit {
            for descriptor in 3..3 + self.files.len() as u64 {
                if passed(self, descriptor) && self.file(descriptor).is_some() && !self.share_writes(descriptor) {
                    return false;
                }
            }
            child.files = (3..).zip(&self.files).map(|(d, f)| f.clone().filter(|_| passed(self, d))).collect();
            child.winx.inherit = (3..67).filter(|&d| passed(self, d)).fold(0, |bits, d| bits | 1 << (d - 3));
            child.winx.ov.inherit_from(&self.winx.ov, child.winx.inherit);
        }
        let Some(std) = launch.std else {
            child.stdio = self.stdio.clone();
            return true;
        };
        for (slot, handle) in std.into_iter().enumerate() {
            // zero or a handle that is none: the child has none either, not the console
            let Some(descriptor) = self.descriptor_of(handle) else {
                child.stdio[slot] = Some(OpenFile::no_handle());
                continue;
            };
            if !self.share_writes(descriptor) {
                return false;
            }
            child.stdio[slot] = self.file(descriptor).cloned();
        }
        true
    }

    /// The program is loaded into a new child, by the loader of its kind (PE32 or PE32+): the child and where its
    /// first thread starts. Everything is checked here before anything runs.
    fn load_child(&mut self, launch: &Launch) -> Result<(Box<Process>, First, Place), u32> {
        let mut text = |address: u64| match address {
            0 => Ok(None),
            _ => self.text_of(address, -1, launch.wide).map(Some).ok_or(87u32),
        };
        let (application, line) = (text(launch.application)?, text(launch.line)?);
        let line = line.or_else(|| application.as_ref().map(|p| format!("\"{p}\""))).ok_or(87u32)?;
        if line.len() >= LINE {
            return Err(206);
        }
        let arguments = cmdline::split(&line);
        let place = self.reserve_child().ok_or(8u32)?;
        // the child's environment and current folder are checked before anything is started
        let environment = match launch.environment {
            0 => None,
            block => Some(self.parse_environment(block, launch.flags & CREATE_UNICODE_ENVIRONMENT != 0)?),
        };
        let folder = match launch.folder {
            0 => None,
            address => {
                let name = self.text_of(address, -1, launch.wide).ok_or(87u32)?;
                Some(self.check_folder(&name).map_err(|_| 267u32)?)
            }
        };
        let (path, mut file) = match &application {
            Some(path) => self.program_file(path, false),
            None if line.trim_start().starts_with('"') => self.program_file(&arguments[0], true),
            None => self.unquoted_program(line.trim_start()),
        }
        .ok_or(2u32)?;
        let mut child = Process::new().map_err(|_| 8u32)?;
        child.own.image.lock().0 = self.id;
        child.output_terminal = self.output_terminal;
        child.shared = self.shared.clone();
        child.set_program_folder(&path);
        // before the child is loaded: its DLLs are looked for in its current folder and its PATH too
        child.winx.install = Some(self.installation().clone());
        self.start_environment(&mut child, environment);
        if folder.is_some() {
            child.winx.cwd = folder;
        }
        // Whose write rights and overlay layer the child gets. A program that lies in the overlay was put there by a
        // program, so it gets no more than this one has: not the rights of the folder it claims to lie in.
        let stored = self.ask(Request::InOverlay(path.clone())).is_ok_and(|a| a == [1]);
        let identity = if stored { self.own_program() } else { child.own_program() };
        child.winx.identity = Some(identity.clone());
        // Everything is read as the child sees it: what this program has put into its own layer (a DLL beside
        // another program) must not run with that program's rights.
        let before = self.winx.identity.replace(identity);
        if !stored {
            match self.ask(Request::Load(path.clone())) {
                Ok(seen) => file = seen,
                Err(_) => file.clear(),
            }
        }
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let mut fetch = |p: &str| self.ask(Request::Load(p.into())).ok();
        let first = if win32::is_pe32(&file) {
            child.load_win32(&file, &path, &arguments, &line, &mut fetch).ok().map(First::Bits32)
        } else if file.starts_with(b"MZ") {
            child.load(&file, &mut fetch).ok().map(|entry| First::Bits64 { entry, stack: 0 })
        } else {
            None
        };
        self.winx.identity = before;
        let first = match first.ok_or(193u32)? {
            First::Bits64 { entry, .. } => {
                let stack = child.windows_stack(&arguments, &line).map_err(|_| 8u32)?;
                First::Bits64 { entry, stack }
            }
            other => other,
        };
        Ok((child, first, place))
    }

    /// `CreateProcess` of a program of either kind: loaded, given its handles and started. The error is a Windows
    /// error code. The caller has checked the memory the result goes to.
    pub(in crate::process) fn launch(&mut self, launch: &Launch) -> Result<Started, u32> {
        let (mut child, mut first, _place) = self.load_child(launch)?;
        if !self.pass_handles(&mut child, launch) {
            return Err(5);
        }
        if launch.flags & CREATE_SUSPENDED != 0 {
            // the first thread waits for `ResumeThread` before it goes on to the program
            if let First::Bits64 { entry, .. } = &mut first {
                child.winx.entry = *entry;
                *entry = child.stub_for("$process_gate").map_err(|_| 8u32)?;
            }
            child.own.suspended.store(1, Ordering::Release);
        }
        let id = child.id;
        let process = self.new_object(PROCESS, 1, id);
        let thread = self.new_object(PROCESS, 1, id);
        if process == 0 || thread == 0 {
            return Err(8);
        }
        let slot = task::reserve().ok_or(8u32)?;
        child.own.live.store(1, Ordering::Release);
        let own = child.own.clone();
        let pointer = &mut *child as *mut Process as usize;
        own.address.store(pointer, Ordering::Relaxed);
        self.shared.table.lock().push((id, own.clone()));
        // in the family before this call returns: only then has the program a handle to look it up with
        let (handle, tid) = match first {
            First::Bits64 { entry, stack } => {
                task::spawn_win64(slot, Frame::user(entry, stack), child.root, pointer, 0, child.gs_base)
            }
            First::Bits32(start) => {
                let tid = task::reserve_tid();
                child.name_thread(start.teb, tid);
                let frame = Frame::user32(start.entry, start.stack);
                let (root, view) = (child.root, child.compat_root);
                task::spawn_win32(slot, frame, root, view, pointer, start.tls, start.teb, 0, tid)
            }
        };
        own.targets.add(tid, handle.clone());
        own.first.store(tid, Ordering::Release);
        self.shared.family.lock().push(Child { id, parent: self.id, own, handle, reaped: false, process: child });
        Ok(Started { process, thread, id, tid })
    }

    /// `CreateProcess` of a 64 bit program.
    fn create_process(&mut self, rsp: u64, wide: bool, a: [u64; 4]) -> Result<(), u32> {
        let [inherit, flags, environment, folder, startup, info] =
            [0, 1, 2, 3, 4, 5].map(|n| self.stack_argument(rsp, n));
        if !self.accessible(info, 24, true) {
            return Err(87);
        }
        let std = (startup != 0 && self.peek32(startup.wrapping_add(60)) & USE_STD_HANDLES != 0)
            .then(|| [0, 1, 2].map(|i| self.peek64(startup.wrapping_add(80 + i * 8))));
        let handles = self.handle_list(flags, startup)?;
        let inherit = inherit & 0xFFFF_FFFF != 0;
        let [application, line] = [a[0], a[1]];
        let launch = Launch { application, line, inherit, flags, environment, folder, wide, std, handles };
        let started = self.launch(&launch)?;
        // PROCESS_INFORMATION: process handle, thread handle, process id, thread id
        self.store_qword(info, started.process);
        self.store_qword(info.wrapping_add(8), started.thread);
        self.store_dword(info.wrapping_add(16), started.id);
        self.store_dword(info.wrapping_add(20), started.tid);
        Ok(())
    }

    /// The first thread of a child started suspended waits here for `ResumeThread`. False if it is to end instead:
    /// it was terminated, or the program that made it, which alone can resume it, has ended.
    pub(in crate::process) fn wait_start(&mut self) -> bool {
        let parent = self.own.image.lock().0;
        while self.own.suspended.load(Ordering::Acquire) > 0 {
            if self.interrupted() || self.process_ended(parent) {
                return false;
            }
            task::sleep(1);
        }
        true
    }

    /// The first thread of the child behind the thread handle `CreateProcess` gave.
    pub(super) fn child_first_thread(&mut self, handle: u64) -> Option<Arc<task::Control>> {
        let id = self.process_handle(handle)?;
        let own = self.own_of(id).filter(|_| !self.process_ended(id))?;
        task::control_of_tid(own.first.load(Ordering::Acquire))
    }

    /// `ResumeThread` and `SuspendThread` of the first thread of a child, by the thread handle `CreateProcess`
    /// gave: the count it had, or `u32::MAX` and an error. A child started suspended waits at its gate, a running one
    /// is stopped like any thread.
    pub(super) fn child_thread_count(&mut self, handle: u64, resume: bool) -> u64 {
        let own = self.process_handle(handle).and_then(|id| self.own_of(id));
        let Some(own) = own else {
            self.set_error(6);
            return u64::from(u32::MAX);
        };
        let before = own.suspended.load(Ordering::Acquire);
        if before == 0 {
            let thread = self.child_first_thread(handle);
            let (ends, shared) = (own.clone(), self.shared.clone());
            let doom = move || ends.exiting.load(Ordering::Acquire) || shared.kill.load(Ordering::Acquire);
            return match thread {
                Some(thread) if resume => u64::from(thread.resume()),
                Some(thread) => match self.suspend_thread(&thread, doom) {
                    Some(before) => u64::from(before),
                    None => {
                        self.set_error(5);
                        u64::from(u32::MAX)
                    }
                },
                None => 0,
            };
        }
        if resume {
            own.suspended.store(before - 1, Ordering::Release);
        } else if before < 127 {
            own.suspended.store(before + 1, Ordering::Release);
        } else {
            self.set_error(5);
            return u64::from(u32::MAX);
        }
        u64::from(before)
    }

    /// `TerminateProcess` of another process: its threads end at their next step.
    pub(super) fn terminate(&mut self, id: u32, code: u32) -> bool {
        match self.own_of(id) {
            Some(own) if !self.process_ended(id) => {
                own.exit_code.store(code as i32, Ordering::Release);
                own.exiting.store(true, Ordering::Release);
                true
            }
            _ => {
                self.set_error(5);
                false
            }
        }
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let boolean = |ok: bool| Done::Return(ok as u64);
    match name {
        // the first thread of a child started suspended: waits for `ResumeThread` of its parent, or for the end
        "ProcessGate" => match p.wait_start() {
            true => Done::Enter(p.winx.entry, rsp, [0; 4]),
            // as a thread: the code of a `TerminateProcess` stays
            false => Done::ThreadExit(1),
        },
        // CreateProcess(application, command line, process attributes, thread attributes, inherit, flags,
        // environment, folder, startup information, &process information)
        "CreateProcessA" | "CreateProcessW" => match p.create_process(rsp, name.ends_with('W'), a) {
            Ok(()) => boolean(true),
            Err(error) => {
                p.set_error(error);
                boolean(false)
            }
        },
        // OpenProcess(access, inherit, id): the processes of this program only
        "OpenProcess" => {
            let id = a[2] as u32;
            if p.own_of(id).is_none() {
                p.set_error(87);
                return Done::Return(0);
            }
            Done::Return(p.new_object(PROCESS, 1, id))
        }
        "GetExitCodeProcess" => {
            let Some(id) = p.process_handle(a[0]) else {
                p.set_error(6);
                return boolean(false);
            };
            let code = p.exit_code_of(id);
            p.store_dword(a[1], code);
            boolean(true)
        }
        // of a thread of a child only its first is known: it ends with the process
        "GetExitCodeThread" if p.object_kind(a[0]) == Some(PROCESS) => {
            let id = p.word(a[0], COUNT).load(Ordering::Acquire);
            let code = p.exit_code_of(id);
            p.store_dword(a[1], code);
            boolean(true)
        }
        "TerminateProcess" => match p.process_handle(a[0]) {
            Some(id) if id == p.id => Done::Exit(a[1] as i32),
            Some(id) => boolean(p.terminate(id, a[1] as u32)),
            None => {
                p.set_error(6);
                boolean(false)
            }
        },
        _ => Done::Next,
    }
}
