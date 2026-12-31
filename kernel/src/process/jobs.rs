//! Programs that run in the background or in a terminal window.

use super::run::run_with;
use super::*;
use crate::input::{self, Target};

/// A program started in the background with `run file &`.
pub(super) struct Job {
    pub(super) id: u32,
    pub(super) name: String,
    pub(super) shared: Option<Arc<Shared>>,
    /// None while running, then the exit code.
    pub(super) exit: Option<i32>,
    /// A program a terminal window waits for: it reads that terminal's keys.
    pub(super) terminal: Option<u8>,
    /// The text console that started it: its shell serves the requests, `ps` and `kill` there see it.
    pub(super) console: u8,
    /// To be ended as soon as it has started (asked before its program was loaded).
    pub(super) doomed: bool,
}

pub(super) static JOBS: Lock<Vec<Job>> = Lock::new(Vec::new());
static NEXT_JOB: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);
/// Programs of terminal windows that ended: terminal, program, what to print.
static FINISHED: Lock<Vec<(u8, u32, String)>> = Lock::new(Vec::new());
static BG_REQUESTS: Lock<Vec<(u32, u8, Request)>> = Lock::new(Vec::new());
static BG_RESPONSES: Lock<Vec<(u32, Response)>> = Lock::new(Vec::new());

/// Starts a program on a thread of its own. Its file requests wait in a queue that
/// the shell serves (`next_background_request`) whenever it is at the prompt.
pub fn start_background(name: &str, file: Vec<u8>, arguments: Vec<String>, listen: bool) -> Result<u32, String> {
    {
        let jobs = JOBS.lock();
        if jobs.iter().filter(|j| j.exit.is_none()).count() >= 8 {
            return Err(String::from("too many programs in the background"));
        }
    }
    let id = NEXT_JOB.fetch_add(1, Ordering::Relaxed);
    let vt = task::console();
    {
        let mut jobs = JOBS.lock();
        jobs.retain(|j| j.exit.is_none()); // finished ones were reported when they ended
        jobs.push(Job {
            id,
            name: String::from(name),
            shared: None,
            exit: None,
            terminal: None,
            console: vt,
            doomed: false,
        });
    }
    let label = String::from(name);
    // a desktop terminal has its own screen: the output goes there through the thread's console, not a tag
    let owner = if console::in_terminal() { console::NO_TERMINAL } else { console::origin() };
    task::spawn(move || {
        let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let serve = |request| {
            BG_REQUESTS.lock().push((id, vt, request));
            wake_background();
            loop {
                let mut responses = BG_RESPONSES.lock();
                if let Some(at) = responses.iter().position(|(i, _)| *i == id) {
                    return responses.remove(at).1;
                }
                drop(responses);
                task::wait(key(&BG_RESPONSES), 1);
            }
        };
        let code = match run_with(Some(id), owner, &file, &words, serve, None, listen, None) {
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
/// those of background programs; keys come from the input target `Target::job(id)`; the end is reported by `take_finished`.
pub fn start_interactive(arguments: Vec<String>, terminal: u8) -> Result<u32, String> {
    let Some(path) = arguments.first().cloned() else { return Err(String::from("usage: run <file> [arguments]")) };
    {
        let jobs = JOBS.lock();
        if jobs.iter().filter(|j| j.exit.is_none()).count() >= 8 {
            return Err(String::from("too many programs running"));
        }
    }
    let id = NEXT_JOB.fetch_add(1, Ordering::Relaxed);
    let vt = task::console();
    {
        let mut jobs = JOBS.lock();
        jobs.retain(|j| j.exit.is_none());
        jobs.push(Job {
            id,
            name: path.clone(),
            shared: None,
            exit: None,
            terminal: Some(terminal),
            console: vt,
            doomed: false,
        });
    }
    task::spawn(move || {
        let serve = |request| {
            BG_REQUESTS.lock().push((id, vt, request));
            wake_background();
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
        let outcome = match serve(Request::Load(path.clone())) {
            Ok(file) => run_with(Some(id), terminal, &file, &words, serve, Some(Target::job(id)), false, None),
            Err(e) => Err(String::from(e)),
        };
        let (code, text) = match outcome {
            Ok(0) => (0, String::new()),
            Ok(code) => (code, alloc::format!("exit code {code}\n")),
            Err(e) => (-1, alloc::format!("error: {e}\n")),
        };
        input::close(Target::job(id));
        if let Some(j) = JOBS.lock().iter_mut().find(|j| j.id == id) {
            j.exit = Some(code);
        }
        FINISHED.lock().push((terminal, id, text));
    });
    Ok(id)
}

/// Programs of terminal windows that have ended since the last call.
pub fn take_finished() -> Vec<(u8, u32, String)> {
    core::mem::take(&mut *FINISHED.lock())
}

/// What the shell waits on while it is idle: woken by a request of a background program and by console input.
pub fn background_key() -> usize {
    key(&BG_REQUESTS)
}

static BG_EVENTS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Wakes whoever waits on `background_key`; counted, so that a waiter can tell it came before its sleep.
pub fn wake_background() {
    BG_EVENTS.fetch_add(1, Ordering::Release);
    task::wake(key(&BG_REQUESTS));
}

/// How often `wake_background` was called: taken before looking, compared again after announcing the sleep.
pub fn background_events() -> u64 {
    BG_EVENTS.load(Ordering::Acquire)
}

/// Does a background program of the caller's console wait for a file?
pub(super) fn background_waiting() -> bool {
    let vt = task::console();
    BG_REQUESTS.lock().iter().any(|(_, owner, _)| *owner == vt)
}

/// The next file request of a background program, if one waits.
/// Only programs started on the caller's console: each console's files and session serve its own.
pub fn next_background_request() -> Option<(u32, Request)> {
    let vt = task::console();
    let mut queue = BG_REQUESTS.lock();
    let at = queue.iter().position(|(_, owner, _)| *owner == vt)?;
    let (id, _, request) = queue.remove(at);
    Some((id, request))
}

pub fn answer_background(id: u32, response: Response) {
    BG_RESPONSES.lock().push((id, response));
    task::wake(key(&BG_RESPONSES));
}

/// One line per background program of the caller's console, for `ps`.
pub fn job_list() -> Vec<String> {
    let vt = task::console();
    JOBS.lock()
        .iter()
        .filter(|j| j.console == vt)
        .map(|j| match j.exit {
            None => alloc::format!("{:>3}  running   {}", j.id, j.name),
            Some(code) => alloc::format!("{:>3}  done ({code})  {}", j.id, j.name),
        })
        .collect()
}

/// (number, name, exit code once it has finished) of every program in the background of the caller's console,
/// for `top`.
pub fn job_info() -> Vec<(u32, String, Option<i32>)> {
    let vt = task::console();
    JOBS.lock().iter().filter(|j| j.console == vt).map(|j| (j.id, j.name.clone(), j.exit)).collect()
}

/// Does background program `id` still run?
pub fn job_running(id: u32) -> bool {
    JOBS.lock().iter().any(|j| j.id == id && j.exit.is_none())
}

/// Running programs started on console `vt`, for `tty`.
pub fn job_count(vt: u8) -> usize {
    JOBS.lock().iter().filter(|j| j.console == vt && j.exit.is_none()).count()
}

/// Is a program started on console `owner` one of console `vt`'s? Its own, and for the desktop's console also
/// those of the desktop's terminal windows (the Task Manager lists and ends them).
pub(super) fn seen_from(owner: u8, vt: u8) -> bool {
    owner == vt || (console::is_terminal(owner) && console::home(owner) == vt)
}

/// Asks a background program of the caller's console to end (like Ctrl+C).
pub fn kill_job(id: u32) -> Result<(), &'static str> {
    let vt = task::console();
    let jobs = JOBS.lock();
    let job = jobs.iter().find(|j| j.id == id && seen_from(j.console, vt)).ok_or("no such program")?;
    if job.exit.is_some() {
        return Err("it has finished already");
    }
    let shared = job.shared.as_ref().ok_or("it is still starting")?;
    shared.kill.store(true, Ordering::Release);
    task::wake(key(&shared.input));
    Ok(())
}

/// Ends every program that runs in the background or in a terminal window, on every console (the duress wipe).
pub fn end_all_jobs() {
    end_jobs(|_| true);
}

/// Ends the programs started on the caller's console and on its mux panes (on logout: they belong to its session).
pub fn end_console_jobs() {
    let vt = task::console();
    let home = crate::console::home(vt);
    end_jobs(|job| crate::console::home(job.console) == home);
}

/// Ends the programs started on the caller's own screen only (a mux pane that closes).
pub fn end_screen_jobs() {
    let vt = task::console();
    end_jobs(|job| job.console == vt);
}

fn end_jobs(which: impl Fn(&Job) -> bool) {
    for job in JOBS.lock().iter_mut().filter(|j| j.exit.is_none() && which(j)) {
        job.doomed = true;
        if let Some(shared) = &job.shared {
            shared.kill.store(true, Ordering::Release);
            task::wake(key(&shared.input));
        }
    }
}
