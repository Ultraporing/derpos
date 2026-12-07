//! Running a program on its own thread and serving its requests.

use super::jobs::JOBS;
use super::*;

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

pub(super) fn run_with(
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
