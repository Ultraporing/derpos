//! Child processes of Windows programs, for 32 and 64 bit: CreateProcess, waiting, exit codes, pipes, what a child
//! inherits, TerminateProcess. `children [OTHER]` runs the checks; OTHER is this program built for the other size. The
//! program starts itself as `children child WHAT ...`. No standard library: `derptool` builds it with the compiler
//! alone. The output is the same on Windows and on DerpOS.

#![no_std]
#![no_main]
// the loops of memset and the like must not become calls of themselves
#![no_builtins]

mod mem;
mod win;

use win::*;

/// The command line of the children of this program: its own name, then `child` and what they do.
fn command(program: &str, what: &str, number: usize) -> Text {
    let mut line = Text::new();
    line.add(program).add(" child ").add(what).add(" ").number(number as u32).add("\0");
    line
}

/// Starts `program` as a child that does `what`. Zero handles in `std` mean: no STARTF_USESTDHANDLES.
fn start(program: &str, what: &str, number: usize, inherit: bool, flags: u32, std: [Handle; 3]) -> Option<Child> {
    let mut line = command(program, what, number);
    let mut startup = StartupInfo::new(std);
    let mut child = Child::default();
    let ok = unsafe {
        CreateProcessA(NULL, line.bytes(), NULL, NULL, inherit as i32, flags, NULL, NULL, &mut startup, &mut child)
    };
    (ok != 0).then_some(child)
}

/// Waits for the child and closes its handles: its exit code.
fn finish(child: Child) -> u32 {
    unsafe {
        WaitForSingleObject(child.process, INFINITE);
        let mut code = 0;
        GetExitCodeProcess(child.process, &mut code);
        CloseHandle(child.process);
        CloseHandle(child.thread);
        code
    }
}

fn run(program: &str, what: &str, number: usize) -> u32 {
    start(program, what, number, true, 0, [0; 3]).map_or(u32::MAX, finish)
}

/// A pipe whose end number `kept` stays with this program, the other one is inherited.
fn pipe(kept: usize) -> [Handle; 2] {
    let security = Security::inherit();
    let mut ends = [0; 2];
    unsafe {
        CreatePipe(&mut ends[0], &mut ends[1], &security, 0);
        SetHandleInformation(ends[kept], 1, 0);
    }
    ends
}

fn close(handle: Handle) {
    unsafe { CloseHandle(handle) };
}

/// Input and output of a child through pipes.
fn redirected(program: &str) {
    let (input, output) = (pipe(1), pipe(0));
    let std = [input[0], output[1], output[1]];
    let Some(child) = start(program, "echo", 0, true, 0, std) else { return say("redirect: not started") };
    close(input[0]);
    close(output[1]);
    write_to(input[1], b"through the pipes");
    close(input[1]);
    let mut all = Text::new();
    all.read_all(output[0]);
    close(output[0]);
    let mut line = Text::new();
    line.add("redirect: ").add(all.as_str()).add(" ").number(finish(child));
    say(line.as_str());
}

/// A child is given the number of a handle and says whether it can write there.
fn inherited(program: &str) {
    for (name, inheritable, inherit) in [("yes", true, true), ("not marked", false, true), ("not asked", true, false)] {
        let mut ends = pipe(0);
        unsafe { SetHandleInformation(ends[1], 1, inheritable as u32) };
        let code = start(program, "use", ends[1] as usize, inherit, 0, [0; 3]).map_or(u32::MAX, finish);
        close(core::mem::take(&mut ends[1]));
        let mut all = Text::new();
        all.read_all(ends[0]);
        close(ends[0]);
        let mut line = Text::new();
        line.add("inherit ").add(name).add(": ").number(code).add(" [").add(all.as_str()).add("]");
        say(line.as_str());
    }
    // a duplicate that is inheritable, of an end that is not
    let ends = pipe(0);
    let mut duplicate = 0;
    unsafe {
        SetHandleInformation(ends[1], 1, 0);
        let me = GetCurrentProcess();
        DuplicateHandle(me, ends[1], me, &mut duplicate, 0, 1, 2);
    }
    let code = start(program, "use", duplicate as usize, true, 0, [0; 3]).map_or(u32::MAX, finish);
    close(duplicate);
    close(ends[1]);
    let mut all = Text::new();
    all.read_all(ends[0]);
    close(ends[0]);
    let mut line = Text::new();
    line.add("inherit duplicate: ").number(code).add(" [").add(all.as_str()).add("]");
    say(line.as_str());
}

/// A file opened with inheritable security attributes is the child's too.
fn inherited_file(program: &str) {
    let mut name = Text::new();
    name.add(program).add("\0");
    let security = Security::inherit();
    // GENERIC_READ, FILE_SHARE_READ, OPEN_EXISTING
    let file = unsafe { CreateFileA(name.bytes(), 0x8000_0000, 1, &security, 3, 0, 0) };
    let code = start(program, "read", file as usize, true, 0, [0; 3]).map_or(u32::MAX, finish);
    close(file);
    let mut line = Text::new();
    line.add("inherit file: ").number(code);
    say(line.as_str());
}

/// A child given zero and an invalid handle as standard handles has none there.
fn without_handles(program: &str) {
    let output = pipe(0);
    let Some(child) = start(program, "none", 0, true, 0, [0, output[1], -1]) else { return say("none: not started") };
    close(output[1]);
    let mut all = Text::new();
    all.read_all(output[0]);
    close(output[0]);
    let mut line = Text::new();
    line.add("no handles: ").number(finish(child)).add(" [").add(all.as_str()).add("]");
    say(line.as_str());
}

fn ended(program: &str) {
    let Some(child) = start(program, "sleep", 0, true, 0, [0; 3]) else { return say("terminate: not started") };
    let mut code = 0;
    let mut line = Text::new();
    unsafe {
        let waited = WaitForSingleObject(child.process, 50);
        GetExitCodeProcess(child.process, &mut code);
        let other = OpenProcess(0x1F_0FFF, 0, child.pid);
        let ok = TerminateProcess(other, 9);
        CloseHandle(other);
        line.add("terminate: ")
            .number(waited)
            .add(" ")
            .number(code)
            .add(" ")
            .number(ok as u32)
            .add(" ")
            .number(finish(child));
    }
    say(line.as_str());
}

fn suspended(program: &str) {
    let Some(child) = start(program, "exit", 5, true, CREATE_SUSPENDED, [0; 3]) else {
        return say("suspended: not started");
    };
    let mut line = Text::new();
    unsafe {
        let waited = WaitForSingleObject(child.process, 100);
        let before = ResumeThread(child.thread);
        line.add("suspended: ").number(waited).add(" ").number(before).add(" ").number(finish(child));
    }
    say(line.as_str());
}

fn unicode(program: &str) {
    let mut wide = [0u16; 256];
    for (to, from) in wide.iter_mut().zip(command(program, "exit", 6).bytes_slice()) {
        *to = *from as u16;
    }
    let mut startup = StartupInfo::new([0; 3]);
    let mut child = Child::default();
    let ok = unsafe { CreateProcessW(NULL, wide.as_mut_ptr(), NULL, NULL, 0, 0, NULL, NULL, &mut startup, &mut child) };
    let mut line = Text::new();
    line.add("wide: ").number(ok as u32).add(" ").number(if ok != 0 { finish(child) } else { 0 });
    say(line.as_str());
}

/// Calls with pointers and handles that are none: refused, nothing happens.
fn refused() {
    let mut startup = StartupInfo::new([0; 3]);
    let mut child = Child::default();
    let mut missing = *b"no-such-program.exe\0";
    let mut code = 0;
    let mut errors = [0u32; 4];
    unsafe {
        let mut failed = |n: usize, ok: i32| errors[n] = if ok == 0 { GetLastError() } else { 0 };
        failed(0, CreateProcessA(NULL, core::ptr::null_mut(), NULL, NULL, 0, 0, NULL, NULL, &mut startup, &mut child));
        failed(1, CreateProcessA(NULL, missing.as_mut_ptr(), NULL, NULL, 0, 0, NULL, NULL, &mut startup, &mut child));
        failed(2, TerminateProcess(0x1234, 0));
        failed(3, GetExitCodeProcess(0x1234, &mut code));
    }
    let mut line = Text::new();
    line.add("refused:");
    for error in errors {
        line.add(" ").number(error);
    }
    say(line.as_str());
}

/// Pointers no memory is behind. Windows writes through them in the program itself, so this is not run there.
fn bad_pointers(program: &str) -> u32 {
    let mut line = Text::new();
    line.add("bad pointers:");
    let mut startup = StartupInfo::new([0; 3]);
    let mut child = Child::default();
    let mut end = 0;
    for bad in [1usize, usize::MAX - 4] {
        let mut good = command(program, "exit", 0);
        let started = unsafe {
            let information = bad as *mut Child;
            CreateProcessA(NULL, good.bytes(), NULL, NULL, 0, 0, NULL, NULL, &mut startup, information)
        };
        let named = unsafe {
            CreateProcessA(
                bad as *const _,
                core::ptr::null_mut(),
                NULL,
                NULL,
                0,
                0,
                NULL,
                NULL,
                &mut startup,
                &mut child,
            )
        };
        let folder = unsafe {
            let at = bad as *const _;
            CreateProcessA(NULL, good.bytes(), NULL, NULL, 0, 0, at, at, &mut startup, &mut child)
        };
        let piped = unsafe { CreatePipe(bad as *mut Handle, &mut end, core::ptr::null(), 0) };
        for ok in [started, named, folder, piped] {
            line.add(" ").number(ok as u32);
        }
    }
    say(line.as_str());
    other_process(program);
    7
}

/// Handles are not moved into or out of another process. Windows allows that, so this is not run there.
fn other_process(program: &str) {
    let Some(child) = start(program, "sleep", 0, false, 0, [0; 3]) else { return say("other process: not started") };
    let mut new = 0;
    let mut line = Text::new();
    line.add("other process:");
    unsafe {
        let me = GetCurrentProcess();
        let output = GetStdHandle(STD_OUTPUT);
        for (from, to) in [(me, child.process), (child.process, me), (me, 0x1234)] {
            let ok = DuplicateHandle(from, output, to, &mut new, 0, 0, 2);
            line.add(" ").number(ok as u32).add(" ").number(GetLastError());
        }
        TerminateProcess(child.process, 1);
    }
    finish(child);
    say(line.as_str());
}

/// Only so many children run at once: a program cannot fill the machine with them.
fn limited(program: &str) {
    const TRIED: usize = 24;
    let mut children = [Child::default(); TRIED];
    let mut started = 0;
    while started < TRIED {
        let Some(child) = start(program, "sleep", 0, false, 0, [0; 3]) else { break };
        children[started] = child;
        started += 1;
    }
    for &child in &children[..started] {
        unsafe { TerminateProcess(child.process, 1) };
        finish(child);
    }
    let mut line = Text::new();
    // Windows has no such limit: there all of them start
    line.add("limit: ").add(if started == TRIED { "none" } else { "kept" });
    say(line.as_str());
}

fn child(what: &str, number: usize) -> u32 {
    match what {
        "exit" => number as u32,
        "sleep" => {
            unsafe { Sleep(60_000) };
            0
        }
        "echo" => {
            let mut all = Text::new();
            all.read_all(unsafe { GetStdHandle(STD_INPUT) });
            write_to(unsafe { GetStdHandle(STD_OUTPUT) }, all.as_str().as_bytes());
            3
        }
        "use" => u32::from(!write_to(number as Handle, b"used")),
        "read" => {
            let mut start = [0u8; 2];
            let mut done = 0;
            unsafe { ReadFile(number as Handle, start.as_mut_ptr(), 2, &mut done, NULL) };
            u32::from(done != 2 || start != *b"MZ")
        }
        // neither the console nor anything else behind the handles it was not given
        "none" => {
            let (input, error) = unsafe { (GetStdHandle(STD_INPUT), GetStdHandle(STD_ERROR)) };
            let mut byte = 0u8;
            let mut done = 0;
            let read = unsafe { ReadFile(input, &mut byte, 1, &mut done, NULL) } != 0;
            let written = write_to(error, b"on the console");
            let none = [input, error].into_iter().all(|h| h == 0 || h == -1);
            say(if none && !read && !written { "none" } else { "some" });
            0
        }
        // leaves a child behind that nobody will ever resume
        "orphan" => {
            let program = argument(0).unwrap_or("");
            start(program, "exit", 0, true, CREATE_SUSPENDED, [0; 3]).map_or(1, |_| 0)
        }
        _ => 99,
    }
}

fn parent(program: &str, other: Option<&str>) -> u32 {
    let mut line = Text::new();
    line.add("exit codes: ").number(run(program, "exit", 0)).add(" ").number(run(program, "exit", 42));
    say(line.as_str());
    unicode(program);
    redirected(program);
    inherited(program);
    inherited_file(program);
    without_handles(program);
    ended(program);
    suspended(program);
    refused();
    limited(program);
    if let Some(other) = other {
        let mut line = Text::new();
        line.add("other size: ").number(run(other, "exit", 17));
        say(line.as_str());
        redirected(other);
    }
    let mut line = Text::new();
    line.add("orphan: ").number(run(program, "orphan", 0));
    say(line.as_str());
    say("children: done");
    7
}

#[unsafe(no_mangle)]
pub extern "C" fn start_program() -> ! {
    let program = argument(0).unwrap_or("");
    let code = match argument(1) {
        Some("child") => {
            let number = argument(3).and_then(|n| n.parse().ok()).unwrap_or(0);
            child(argument(2).unwrap_or(""), number)
        }
        Some("bad") => bad_pointers(program),
        other => parent(program, other),
    };
    unsafe { ExitProcess(code) }
}
