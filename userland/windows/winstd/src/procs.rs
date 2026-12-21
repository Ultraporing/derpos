//! `hello-winstd procs SELF`: child processes, pipes and handle inheritance. `SELF` is this program's own file, started
//! again as `child ...`. The output is the same on Windows and on DerpOS: no handle values, no process ids.

use std::ffi::c_void;

pub(crate) type Handle = isize;

#[repr(C)]
struct SecurityAttributes {
    length: u32,
    descriptor: *const c_void,
    inherit: i32,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct StartupInfo {
    pub cb: u32,
    reserved: usize,
    desktop: usize,
    title: usize,
    x: [u32; 7],
    flags: u32,
    show: u16,
    reserved2: u16,
    reserved3: usize,
    input: Handle,
    output: Handle,
    error: Handle,
}

impl StartupInfo {
    pub fn new() -> Self {
        StartupInfo { cb: size_of::<StartupInfo>() as u32, ..Default::default() }
    }
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct ProcessInfo {
    pub process: Handle,
    pub thread: Handle,
    pub pid: u32,
    pub tid: u32,
}

unsafe extern "system" {
    fn CreatePipe(read: *mut Handle, write: *mut Handle, security: *const SecurityAttributes, size: u32) -> i32;
    fn PeekNamedPipe(
        pipe: Handle,
        buffer: *mut u8,
        size: u32,
        read: *mut u32,
        available: *mut u32,
        left: *mut u32,
    ) -> i32;
    fn ReadFile(file: Handle, buffer: *mut u8, size: u32, done: *mut u32, overlapped: *const c_void) -> i32;
    fn WriteFile(file: Handle, buffer: *const u8, size: u32, done: *mut u32, overlapped: *const c_void) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetFileType(handle: Handle) -> u32;
    fn GetStdHandle(which: u32) -> Handle;
    fn SetHandleInformation(handle: Handle, mask: u32, flags: u32) -> i32;
    fn GetHandleInformation(handle: Handle, flags: *mut u32) -> i32;
    fn CreateProcessW(
        application: *const u16,
        command_line: *mut u16,
        process_security: *const SecurityAttributes,
        thread_security: *const SecurityAttributes,
        inherit: i32,
        flags: u32,
        environment: *const c_void,
        directory: *const u16,
        startup: *const StartupInfo,
        info: *mut ProcessInfo,
    ) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn GetExitCodeProcess(process: Handle, code: *mut u32) -> i32;
    fn GetExitCodeThread(thread: Handle, code: *mut u32) -> i32;
    fn TerminateProcess(process: Handle, code: u32) -> i32;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    fn ExitProcess(code: u32) -> !;
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *const SecurityAttributes,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    fn GetFileSize(file: Handle, high: *mut u32) -> u32;
    fn Sleep(milliseconds: u32);
    fn GetLastError() -> u32;
    fn SetLastError(error: u32);
}

const INFINITE: u32 = u32::MAX;
const STD_INPUT: u32 = -10i32 as u32;
const STD_OUTPUT: u32 = -11i32 as u32;
const STD_ERROR: u32 = -12i32 as u32;
const USE_STD_HANDLES: u32 = 0x100;

/// The last error after a call that said `ok`, 0 if it did.
fn error(ok: i32) -> u32 {
    if ok != 0 { 0 } else { unsafe { GetLastError() } }
}

fn read(handle: Handle, buffer: &mut [u8]) -> (i32, u32, u32) {
    let mut done = 0;
    let ok = unsafe { ReadFile(handle, buffer.as_mut_ptr(), buffer.len() as u32, &mut done, std::ptr::null()) };
    (ok, done, error(ok))
}

fn write(handle: Handle, data: &[u8]) -> (i32, u32, u32) {
    let mut done = 0;
    let ok = unsafe { WriteFile(handle, data.as_ptr(), data.len() as u32, &mut done, std::ptr::null()) };
    (ok, done, error(ok))
}

/// Everything up to the end of the pipe, and the error that ended it.
fn read_all(handle: Handle) -> (String, u32) {
    let mut all = Vec::new();
    let mut buffer = [0u8; 256];
    loop {
        let (ok, n, e) = read(handle, &mut buffer);
        all.extend_from_slice(&buffer[..n as usize]);
        if ok == 0 || n == 0 {
            return (String::from_utf8_lossy(&all).into_owned(), e);
        }
    }
}

fn pipe(inherit: bool) -> (Handle, Handle) {
    let security = SecurityAttributes {
        length: size_of::<SecurityAttributes>() as u32,
        descriptor: std::ptr::null(),
        inherit: inherit as i32,
    };
    let (mut r, mut w) = (0, 0);
    unsafe { CreatePipe(&mut r, &mut w, &security, 0) };
    (r, w)
}

pub(crate) fn close(handle: Handle) -> i32 {
    unsafe { CloseHandle(handle) }
}

pub(crate) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Starts `program` with the command line; the error if it could not be.
fn start(application: Option<&str>, line: &str, inherit: bool, std: Option<[Handle; 3]>) -> Result<ProcessInfo, u32> {
    let application = application.map(wide);
    let mut line = wide(line);
    let mut startup = StartupInfo { cb: size_of::<StartupInfo>() as u32, ..Default::default() };
    if let Some([i, o, e]) = std {
        (startup.flags, startup.input, startup.output, startup.error) = (USE_STD_HANDLES, i, o, e);
    }
    let mut info = ProcessInfo::default();
    let ok = unsafe {
        CreateProcessW(
            application.as_ref().map_or(std::ptr::null(), |a| a.as_ptr()),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            inherit as i32,
            0,
            std::ptr::null(),
            std::ptr::null(),
            &startup,
            &mut info,
        )
    };
    if ok != 0 { Ok(info) } else { Err(error(ok)) }
}

fn exit_code(process: Handle) -> u32 {
    let mut code = 0;
    unsafe { GetExitCodeProcess(process, &mut code) };
    code
}

fn wait(handle: Handle, milliseconds: u32) -> u32 {
    unsafe { WaitForSingleObject(handle, milliseconds) }
}

/// Waits for the child, prints how it ended and closes its handles.
pub(crate) fn finish(name: &str, child: ProcessInfo) {
    let waited = wait(child.process, INFINITE);
    let mut thread = 0;
    unsafe { GetExitCodeThread(child.thread, &mut thread) };
    println!("{name}: waited {waited}, code {}, thread {thread}, {}", exit_code(child.process), wait(child.thread, 0));
    close(child.thread);
    close(child.process);
}

fn pipes() {
    let (r, w) = pipe(false);
    let mut buffer = [0u8; 16];
    let (mut n, mut available) = (0, 0);
    let ok = unsafe { PeekNamedPipe(r, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut available, &mut n) };
    println!("peek empty: {ok} {available}");
    println!("types: {} {}", unsafe { GetFileType(r) }, unsafe { GetFileType(w) });
    println!("write: {:?}", write(w, b"abcdef"));
    let ok = unsafe { PeekNamedPipe(r, buffer.as_mut_ptr(), 4, &mut n, &mut available, std::ptr::null_mut()) };
    println!("peek: {ok} {n} {available} {}", String::from_utf8_lossy(&buffer[..n as usize]));
    println!("read part: {:?}", read(r, &mut buffer[..4]));
    println!("read rest: {:?} {}", read(r, &mut buffer), String::from_utf8_lossy(&buffer[..2]));
    write(w, b"last");
    close(w);
    println!("read after close: {:?}", read(r, &mut buffer));
    println!("read at end: {:?}", read(r, &mut buffer));
    let ok = unsafe {
        SetLastError(0);
        PeekNamedPipe(r, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut available, std::ptr::null_mut())
    };
    println!("peek at end: {ok} {}", error(ok));
    close(r);
    let (r, w) = pipe(false);
    close(r);
    println!("write without reader: {:?}", write(w, b"x"));
    close(w);
    let (r, w) = pipe(true);
    let mut flags = 0;
    let ok = unsafe { GetHandleInformation(r, &mut flags) };
    println!("inherit: {ok} {flags}");
    let ok = unsafe { SetHandleInformation(r, 1, 0) };
    unsafe { GetHandleInformation(r, &mut flags) };
    println!("not inherit: {ok} {flags}");
    close(r);
    close(w);
}

fn children(program: &str) {
    let line = |rest: &str| format!("\"{program}\" child {rest}");
    match start(Some(program), &line("exit 7"), false, None) {
        Ok(child) => finish("exit", child),
        Err(e) => return println!("start failed: {e}"),
    }
    match start(Some(program), &line("exit 3221225477"), false, None) {
        Ok(child) => finish("large code", child),
        Err(e) => println!("start failed: {e}"),
    }
    match start(None, &line("args one \"two three\" fo\\\"ur \"\" five\\"), false, None) {
        Ok(child) => finish("args", child),
        Err(e) => println!("start failed: {e}"),
    }
    let missing = start(Some("nothing.exe"), "nothing.exe", false, None).err();
    println!("missing: {missing:?}");
}

fn redirect(program: &str) {
    let (child_in, to_child) = pipe(true);
    let (from_child, child_out) = pipe(true);
    unsafe {
        SetHandleInformation(to_child, 1, 0);
        SetHandleInformation(from_child, 1, 0);
    }
    let error_output = unsafe { GetStdHandle(STD_ERROR) };
    let line = format!("\"{program}\" child echo");
    let child = match start(Some(program), &line, true, Some([child_in, child_out, error_output])) {
        Ok(child) => child,
        Err(e) => return println!("start failed: {e}"),
    };
    close(child_in);
    close(child_out);
    println!("while it reads: {} {}", wait(child.process, 0), exit_code(child.process));
    let opened = unsafe { OpenProcess(0x0010_0400, 0, child.pid) };
    println!("opened: {} {}", opened != 0, wait(opened, 20));
    write(to_child, b"hello child\n");
    close(to_child);
    let (said, end) = read_all(from_child);
    println!("child said: {said:?} {end}");
    finish("echo", child);
    println!("opened after: {} {}", wait(opened, 0), exit_code(opened));
    close(opened);
    close(from_child);
    let none = unsafe { OpenProcess(0x0010_0400, 0, 0xFFFF_FFF0) };
    println!("open nothing: {none} {}", unsafe { GetLastError() });
}

fn inherit(program: &str) {
    for (name, inherit) in [("inherited", true), ("not inherited", false)] {
        let (r, w) = pipe(true);
        let line = format!("\"{program}\" child write {w}");
        match start(Some(program), &line, inherit, None) {
            Ok(child) => {
                finish(name, child);
                close(w);
                println!("{name}: {:?}", read_all(r));
            }
            Err(e) => println!("start failed: {e}"),
        }
        close(r);
    }
}

fn terminate(program: &str) {
    let child = match start(Some(program), &format!("\"{program}\" child sleep"), false, None) {
        Ok(child) => child,
        Err(e) => return println!("start failed: {e}"),
    };
    println!("running: {} {}", wait(child.process, 50), exit_code(child.process));
    println!("terminate: {}", unsafe { TerminateProcess(child.process, 9) });
    println!("after terminate: {} {}", wait(child.process, INFINITE), exit_code(child.process));
    let ok = unsafe { TerminateProcess(child.process, 10) };
    println!("terminate again: {ok} {} {}", error(ok), exit_code(child.process));
    close(child.thread);
    close(child.process);
}

/// Children and the parent writing into one inherited file: they share its position.
fn shared_log(program: &str) {
    let security =
        SecurityAttributes { length: size_of::<SecurityAttributes>() as u32, descriptor: std::ptr::null(), inherit: 1 };
    // GENERIC_READ | GENERIC_WRITE, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL
    let log = unsafe { CreateFileW(wide("procs.log").as_ptr(), 0xC000_0000, 3, &security, 2, 0x80, 0) };
    write(log, b"parent|");
    for i in 0..2 {
        match start(Some(program), &format!("\"{program}\" child log {i}"), true, Some([0, log, log])) {
            Ok(child) => finish("log", child),
            Err(e) => println!("start failed: {e}"),
        }
    }
    write(log, b"end");
    println!("log size: {}", unsafe { GetFileSize(log, std::ptr::null_mut()) });
    close(log);
    println!("log: {:?}", std::fs::read_to_string("procs.log").unwrap_or_default());
    let _ = std::fs::remove_file("procs.log");
}

/// A handle that was never passed on is none, and a child blocked in a read can be ended.
fn blocked_reader(program: &str) {
    let (r, w) = pipe(true);
    unsafe { SetHandleInformation(w, 1, 0) };
    match start(Some(program), &format!("\"{program}\" child echo"), true, Some([r, 0, 0])) {
        Ok(child) => {
            println!("reader: {} {}", wait(child.process, 50), unsafe { TerminateProcess(child.process, 11) });
            finish("reader", child);
        }
        Err(e) => println!("start failed: {e}"),
    }
    close(r);
    close(w);
}

/// More children one after the other than can run at once.
fn many(program: &str) {
    let mut ended = 0;
    for i in 0..40u32 {
        let Ok(child) = start(Some(program), &format!("\"{program}\" child exit {i}"), false, None) else { break };
        if wait(child.process, INFINITE) == 0 && exit_code(child.process) == i {
            ended += 1;
        }
        close(child.thread);
        close(child.process);
    }
    println!("many: {ended}");
}

pub fn run(program: &str) {
    pipes();
    children(program);
    redirect(program);
    inherit(program);
    terminate(program);
    shared_log(program);
    blocked_reader(program);
    many(program);
    println!("procs: done");
}

/// The other side: what the child does.
pub fn child(arguments: &[String]) {
    let first = arguments.first().map(String::as_str);
    let second = arguments.get(1).and_then(|a| a.parse::<i64>().ok()).unwrap_or(0);
    match first {
        Some("exit") => unsafe { ExitProcess(second as u32) },
        Some("args") => println!("child args: {:?}", &arguments[1..]),
        Some("echo") => {
            let input = unsafe { GetStdHandle(STD_INPUT) };
            let output = unsafe { GetStdHandle(STD_OUTPUT) };
            let (said, end) = read_all(input);
            let reply = format!("got {said:?}, end {end}, types {} {}", unsafe { GetFileType(input) }, unsafe {
                GetFileType(output)
            });
            write(output, reply.as_bytes());
            unsafe { ExitProcess(3) }
        }
        Some("write") => {
            let written = write(second as Handle, b"through the pipe");
            println!("child write: {written:?}");
        }
        Some("sleep") => unsafe { Sleep(60_000) },
        Some("pipe") => crate::pipes::child(&arguments[1..]),
        Some("env" | "cwd") => crate::procenv::child(arguments),
        Some("log") => unsafe {
            write(GetStdHandle(STD_OUTPUT), format!("out{second}|").as_bytes());
            write(GetStdHandle(STD_ERROR), format!("err{second}|").as_bytes());
        },
        _ => println!("child: what?"),
    }
}
