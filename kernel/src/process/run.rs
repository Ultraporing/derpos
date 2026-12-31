//! Running a program on its own thread and serving its requests.

use super::environ;
use super::jobs::{JOBS, background_waiting};
use super::*;
use crate::input::{self, Target};

/// Runs a program and waits for it, serving its file requests. The keys of `keys` become its standard
/// input through the line discipline of `tty.rs`: line by line (Ctrl+D ends the input) or, once the
/// program asks for it, byte by byte. Ctrl+C interrupts the program (exit code 130 unless it handles
/// SIGINT); Esc is an ordinary key. Without `keys` the input is empty. Files still open for writing at
/// the end are not stored. Returns the exit code.
pub fn run(
    file: &[u8],
    arguments: &[&str],
    serve: impl FnMut(Request) -> Response,
    keys: Option<Target>,
    listen: bool,
) -> Result<i32, String> {
    run_with(None, console::NO_TERMINAL, file, arguments, serve, keys, listen, None)
}

/// `run` for a native test program: what it reported through `REPORT` is put into `results`.
pub fn run_checked(
    file: &[u8],
    arguments: &[&str],
    serve: impl FnMut(Request) -> Response,
    keys: Option<Target>,
    results: &mut Results,
) -> Result<i32, String> {
    run_with(None, console::NO_TERMINAL, file, arguments, serve, keys, false, Some(results))
}

pub(super) fn run_with(
    job: Option<u32>,
    output_terminal: u8,
    file: &[u8],
    arguments: &[&str],
    mut serve: impl FnMut(Request) -> Response,
    keys: Option<Target>,
    listen: bool,
    results: Option<&mut Results>,
) -> Result<i32, String> {
    let mut slot = task::reserve().ok_or("out of memory for the program's thread")?;
    let mut process = Process::new()?;
    process.output_terminal = output_terminal;
    process.screen = job.is_none() && keys.is_some() && output_terminal == console::NO_TERMINAL;
    process.shared.inet.listen.store(listen, Ordering::Release);
    // a job's thread does not say which console started it
    let console = job.and_then(|id| JOBS.lock().iter().find(|j| j.id == id).map(|j| j.console));
    process.shared.loopback.join(crate::console::home(console.unwrap_or_else(task::console)), listen);
    if let Some(program) = arguments.first() {
        process.set_program_folder(program);
        process.exe = String::from(*program);
    }
    // 16 bit (NE) and 32 bit (PE32) Windows programs have loaders and first threads of their own
    let mut win32 = None;
    let (win16, entry, stack) = if win32::is_pe32(file) {
        let mut fetch = |path: &str| serve(Request::Load(path.into())).ok();
        let program = arguments.first().copied().unwrap_or("");
        win32 = Some(process.load_win32(file, program, arguments, &arguments.join(" "), &mut fetch)?);
        (None, 0, 0)
    } else if win16::is_ne(file) {
        let start = process.load_win16(file, arguments)?;
        (Some(start), 0, 0)
    } else {
        let entry = process.load(file, &mut |p| serve(Request::Load(p.into())).ok())?;
        (None, entry, process.build_stack(arguments, &environ::DEFAULT_ENV.map(|e| e.as_bytes().to_vec()))?)
    };
    process.publish(1);
    let shared = process.shared.clone();
    if let Some(id) = job
        && let Some(j) = JOBS.lock().iter_mut().find(|j| j.id == id)
    {
        j.shared = Some(shared.clone());
        shared.kill.store(j.doomed, Ordering::Release);
    }
    let own = process.own.clone();
    // from here until the thread has ended, only it touches `process`
    let pointer = &mut *process as *mut Process;
    own.address.store(pointer as usize, Ordering::Relaxed);
    own.live.store(1, Ordering::Release);
    shared.table.lock().push((process.id, own.clone()));
    if let Some(target) = keys {
        input::open(target);
        tty::set_foreground(target, output_terminal, &shared);
    }
    shared.events.start(keys, process.windows);
    // locked until the first thread is known as a target, so that its `tkill` cannot come too early
    own.lock();
    if !process.windows {
        slot.named(process.id); // gettid of the first thread is getpid, as on Linux
    }
    let (handle, tid) = match (win16, win32) {
        (Some(s), _) => {
            task::spawn_user16(slot, s.frame, process.root, process.compat_root, pointer as usize, s.ldt, s.data)
        }
        (None, Some(s)) => {
            let frame = s.frame();
            let tid = task::reserve_tid();
            process.name_thread(s.teb, tid);
            task::spawn_win32(slot, frame, process.root, process.compat_root, pointer as usize, s.tls, s.teb, 0, tid)
        }
        (None, None) => match process.compat_root {
            0 if process.windows => {
                let frame = Frame::user(entry, stack);
                task::spawn_win64(slot, frame, process.root, pointer as usize, 0, process.gs_base)
            }
            0 => task::spawn_user(slot, entry, stack, process.root, pointer as usize, process.gs_base),
            own_view => task::spawn_user32(slot, entry, stack, process.root, own_view, pointer as usize),
        },
    };
    own.first.store(tid, Ordering::Release);
    own.targets.add(tid, handle.clone());
    own.unlock();
    shared.input_end.store(keys.is_none(), Ordering::Release);
    let mut line = String::new();
    // after a background program's request the next one is likely: look for it this many times before a whole tick
    const SOON: u32 = 50;
    let mut soon = 0;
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
        while let Some(event) = keys.and_then(input::next_event) {
            typed = true;
            // the press and release events first (event devices, console records), then the terminal
            if shared.events.push(&event)
                && let input::Event::Key(k) = event
                && let Some(c) = k.typed()
            {
                tty::feed(&shared, output_terminal, &mut line, c);
            }
        }
        if typed {
            task::wake(key(&shared.input)); // also for the end of input
            task::wake(key(&*shared.events));
        }
        let request = shared.request.lock().take();
        // while the shell waits for a program here, those in the background (a server it talks to) still get their files
        if request.is_none() && job.is_none() && background_waiting() {
            let _ = serve(Request::Background);
            soon = SOON;
            continue;
        }
        if let Some(request) = request {
            let response = serve(request);
            *shared.response.lock() = Some(response);
            task::wake(key(&shared.response));
            continue; // the next request may follow at once
        }
        if soon > 0 {
            soon -= 1;
            task::wait_us(key(&shared.request), 200);
        } else {
            task::wait(key(&shared.request), 1);
        }
    }
    // what the program left of /dev/dri (files of a program a fault ended are dropped with interrupts off)
    super::dri::drain();
    tty::clear_foreground(&shared);
    shared.events.end();
    shared.table.lock().clear();
    drop(core::mem::take(&mut *shared.family.lock())); // the children's memory
    drop(process);
    if let Some(results) = results {
        *results = core::mem::take(&mut *shared.results.lock());
    }
    crate::net::reap(); // connections of its sockets
    Ok(own.exit_code.load(Ordering::Acquire))
}
