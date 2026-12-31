//! `hello-winstd suspended SELF`: a child started with CREATE_SUSPENDED runs nothing until `ResumeThread`. `SELF` is
//! this program's own file, started again as `child ...`.

use crate::procenv::launch;
use crate::procs::{Handle, ProcessInfo, close};

unsafe extern "system" {
    fn GetThreadContext(thread: Handle, context: *mut Context) -> i32;
    fn SetThreadContext(thread: Handle, context: *const Context) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn ResumeThread(thread: Handle) -> u32;
    fn SuspendThread(thread: Handle) -> u32;
    fn TerminateProcess(process: Handle, code: u32) -> i32;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    fn GetExitCodeProcess(process: Handle, code: *mut u32) -> i32;
    fn GetExitCodeThread(thread: Handle, code: *mut u32) -> i32;
}

const CREATE_SUSPENDED: u32 = 4;
const INFINITE: u32 = u32::MAX;
/// A 64 bit CONTEXT in words: its flags (the upper half of the word at 0x30), RCX, RDX and RIP.
const FLAGS: usize = 6;
const CONTROL_INTEGER: u64 = 0x10_0003;
const RCX: usize = 0x80 / 8;
const RDX: usize = 0x88 / 8;
const RIP: usize = 0xF8 / 8;

#[repr(C, align(16))]
struct Context([u64; 154]);

extern "system" fn exit_nine() -> ! {
    unsafe { ExitProcess(9) }
}

fn exit_codes(child: &ProcessInfo) -> (u32, u32) {
    let (mut process, mut thread) = (0, 0);
    unsafe {
        GetExitCodeProcess(child.process, &mut process);
        GetExitCodeThread(child.thread, &mut thread);
    }
    (process, thread)
}

fn start(program: &str, rest: &str) -> Option<ProcessInfo> {
    match launch(program, rest, CREATE_SUSPENDED, None, None) {
        Ok(child) => Some(child),
        Err(e) => {
            println!("start failed: {e}");
            None
        }
    }
}

fn ends(child: ProcessInfo) {
    println!("waited: {}, codes {:?}", unsafe { WaitForSingleObject(child.process, INFINITE) }, exit_codes(&child));
    close(child.thread);
    close(child.process);
}

pub fn run(program: &str) {
    // nothing happens until it is resumed, then it runs to its end
    if let Some(child) = start(program, "args one two") {
        println!("suspended: {} {:?}", unsafe { WaitForSingleObject(child.process, 150) }, exit_codes(&child));
        println!("resume: {}", unsafe { ResumeThread(child.thread) });
        ends(child);
    }
    if let Some(child) = start(program, "exit 5") {
        println!("resume: {}", unsafe { ResumeThread(child.thread) });
        println!("resume again: {}", unsafe { ResumeThread(child.thread) });
        ends(child);
    }
    // suspended twice, resumed twice: it runs after the second
    if let Some(child) = start(program, "exit 6") {
        println!("suspend: {}", unsafe { SuspendThread(child.thread) });
        println!("resume: {}", unsafe { ResumeThread(child.thread) });
        println!("still suspended: {}", unsafe { WaitForSingleObject(child.process, 150) });
        println!("resume: {}", unsafe { ResumeThread(child.thread) });
        ends(child);
    }
    // it can be ended without ever having run
    if let Some(child) = start(program, "args never") {
        println!("terminate: {}", unsafe { TerminateProcess(child.process, 7) });
        ends(child);
    }
    // its first thread: the entry point in RCX (the process block in RDX), which the parent may change
    if let Some(child) = start(program, "exit 5") {
        let mut context = Context([0; 154]);
        context.0[FLAGS] = CONTROL_INTEGER;
        let got = unsafe { GetThreadContext(child.thread, &mut context) } != 0;
        let started = context.0[RCX] != 0 && context.0[RDX] != 0 && context.0[RIP] != context.0[RCX];
        context.0[RCX] = exit_nine as *const () as u64;
        let set = unsafe { SetThreadContext(child.thread, &context) } != 0;
        println!("context: {got} {started} {set}");
        println!("resume: {}", unsafe { ResumeThread(child.thread) });
        ends(child);
    }
    println!("suspended: done");
}
