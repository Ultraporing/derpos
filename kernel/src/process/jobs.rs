//! Programs that run in the background or in a terminal window.

use super::run::run_with;
use super::*;
use crate::input::{self, Target};

/// A program started in the background with `run file &`.
pub(super) struct Job {
    pub(super) id: u32,
    name: String,
    pub(super) shared: Option<Arc<Shared>>,
    /// None while running, then the exit code.
    exit: Option<i32>,
    /// A program a terminal window waits for: it reads that terminal's keys.
    terminal: Option<u8>,
    /// To be ended as soon as it has started (asked before its program was loaded).
    pub(super) doomed: bool,
}

pub(super) static JOBS: Lock<Vec<Job>> = Lock::new(Vec::new());
static NEXT_JOB: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);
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
        jobs.push(Job { id, name: String::from(name), shared: None, exit: None, terminal: None, doomed: false });
    }
    let label = String::from(name);
    let owner = console::origin();
    task::spawn(move || {
        let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let serve = |request| {
            BG_REQUESTS.lock().push((id, request));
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
        let code = match run_with(Some(id), owner, &file, &words, serve, None) {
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
    {
        let mut jobs = JOBS.lock();
        jobs.retain(|j| j.exit.is_none());
        jobs.push(Job { id, name: path.clone(), shared: None, exit: None, terminal: Some(terminal), doomed: false });
    }
    task::spawn(move || {
        let serve = |request| {
            BG_REQUESTS.lock().push((id, request));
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
            Ok(file) => run_with(Some(id), terminal, &file, &words, serve, Some(Target::job(id))),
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

/// (number, name, exit code once it has finished) of every program in the background, for `top`.
pub fn job_info() -> Vec<(u32, String, Option<i32>)> {
    JOBS.lock().iter().map(|j| (j.id, j.name.clone(), j.exit)).collect()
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

/// Ends every program that runs in the background or in a terminal window (on logout: they belong to the session).
pub fn end_all_jobs() {
    for job in JOBS.lock().iter_mut().filter(|j| j.exit.is_none()) {
        job.doomed = true;
        if let Some(shared) = &job.shared {
            shared.kill.store(true, Ordering::Release);
            task::wake(key(&shared.input));
        }
    }
}
