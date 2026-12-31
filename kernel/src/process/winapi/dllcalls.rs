//! `DllMain` and TLS callbacks over the life of a process: attach when a module is loaded and when a thread starts,
//! detach when a thread or the process ends and when `FreeLibrary` lets a DLL go (#77).
//!
//! The calls run in user mode from a list on the program's stack (`Process::call_chain`). A program can forge that
//! list; it then only misleads itself.

use super::*;

/// Marks a call of the list whose FALSE makes loading fail (`DllMain` at process attach).
pub(super) const CHECKED: u64 = 1 << 63;
const PROCESS_DETACH: u64 = 0;
const PROCESS_ATTACH: u64 = 1;
const THREAD_ATTACH: u64 = 2;
const THREAD_DETACH: u64 = 3;
/// ERROR_DLL_INIT_FAILED, and the exit code of a program one of whose DLLs refuses to start.
const INIT_FAILED: u32 = 1114;
const INIT_FAILED_STATUS: i32 = 0xC000_0142_u32 as i32;

/// The start of a thread that has nothing to tell the DLLs: mov rax, rcx; mov rcx, rdx; jmp rax.
pub(super) const PLAIN_START: &str = "$thread_start_plain";
pub(super) const PLAIN_START_CODE: &[u8] = &[0x48, 0x89, 0xC8, 0x48, 0x89, 0xD1, 0xFF, 0xE0];

/// A function to call for a module: a TLS callback, or its `DllMain`.
#[derive(Clone, Copy)]
pub(super) struct Notify {
    pub function: u64,
    pub module: u64,
    pub main: bool,
}

type Call = (u64, [u64; 4]);

impl Process {
    /// The process attach calls of what was just loaded; they are remembered for the later notifications.
    fn attach_calls(&mut self, reserved: u64) -> Vec<Call> {
        let new = core::mem::take(&mut self.winx.init);
        self.winx.started.extend_from_slice(&new);
        let call = |n: Notify| {
            let checked = if n.main { CHECKED } else { 0 };
            (n.function | checked, [n.module, PROCESS_ATTACH, reserved, 0])
        };
        new.into_iter().map(call).collect()
    }

    /// The calls for a new or ending thread; a DLL that said `DisableThreadLibraryCalls` gets no `DllMain` of these.
    fn thread_calls(&self, reason: u64) -> Vec<Call> {
        let wanted = |n: &&Notify| !n.main || !self.winx.quiet.contains(&n.module);
        let call = |n: &Notify| (n.function, [n.module, reason, 0, 0]);
        let mut calls: Vec<Call> = self.winx.started.iter().filter(wanted).map(call).collect();
        if reason == THREAD_DETACH {
            calls.reverse();
        }
        calls
    }

    /// Returns `result` to the program after what was just loaded got its attach calls.
    pub(super) fn attach(&mut self, rsp: u64, result: u64) -> Done {
        let calls = self.attach_calls(0);
        self.attach_chain(rsp, calls, result)
    }

    /// The last error for when the attach calls are done: a `DllMain` may change it on the way.
    pub(super) fn late_error(&mut self, error: u32) {
        let tid = task::current_tid();
        self.winx.late_errors.retain(|e| e.0 != tid);
        self.winx.late_errors.push((tid, error));
    }

    /// The calls, then `$attach_end`, which says the last word on a refusal (a `DllMain` that says goodbye may
    /// change the last error on the way).
    fn attach_chain(&mut self, rsp: u64, mut calls: Vec<Call>, result: u64) -> Done {
        if !calls.is_empty() {
            let Ok(end) = self.stub_for("$attach_end") else { return Done::Exit(INIT_FAILED_STATUS) };
            calls.push((end, [0; 4]));
        }
        self.call_chain(rsp, &calls, Some(result))
    }

    /// The start of the program: the DLLs that came with it, then the entry. One that refuses ends the program.
    fn start_dlls(&mut self, rsp: u64) -> Done {
        let calls = self.attach_calls(1);
        self.winx.starting = true;
        self.attach_chain(rsp, calls, 0)
    }

    /// `ExitThread`: the DLLs hear of it first, then the thread ends.
    pub(super) fn end_thread(&mut self, rsp: u64, code: u64, mut calls: Vec<Call>) -> Done {
        let tid = task::current_tid();
        if !self.winx.ending.contains(&tid) {
            calls.extend(self.thread_calls(THREAD_DETACH));
        }
        if !calls.is_empty()
            && let Ok(finish) = self.stub_for("$thread_finish")
        {
            self.winx.ending.push(tid);
            calls.push((finish, [code, 0, 0, 0]));
            let done = self.call_chain(rsp, &calls, None);
            if !matches!(done, Done::Return(_)) {
                return done;
            }
        }
        Done::ThreadExit(code as i32)
    }

    /// `ExitProcess`: process detach in the calling thread, in the reverse order of loading.
    pub(super) fn end_process(&mut self, rsp: u64, code: u64) -> Done {
        if !core::mem::replace(&mut self.winx.exiting, true)
            && !self.winx.started.is_empty()
            && let Ok(finish) = self.stub_for("$process_finish")
        {
            let call = |n: &Notify| (n.function, [n.module, PROCESS_DETACH, 1, 0]);
            let mut calls: Vec<Call> = self.winx.started.iter().rev().map(call).collect();
            calls.push((finish, [code, 0, 0, 0]));
            let done = self.call_chain(rsp, &calls, None);
            if !matches!(done, Done::Return(_)) {
                return done;
            }
        }
        Done::Exit(code as i32)
    }

    /// The `DllMain` of entry `index` of the list at `at` returned FALSE: the program does not start, or the load
    /// fails. The DLL gets its process detach, what had not started yet is forgotten without a call.
    pub(super) fn attach_refused(&mut self, at: u64, index: u64, count: u64) -> Done {
        if self.winx.starting {
            // not into the output of a parent that captures it
            if self.file(2).is_none() {
                console::print_for(self.output_terminal, "\nerror: a DLL of the program failed to start (DllMain)\n");
            }
            return Done::Exit(INIT_FAILED_STATUS);
        }
        let entry = |i: u64| at.wrapping_add(0x50 + i * 40); // index < count <= 4096 (ChainNext)
        let failed = self.peek64(entry(index).wrapping_add(8));
        let function = self.peek64(entry(index)) & !CHECKED;
        let mut gone = alloc::vec![failed];
        let Ok(nothing) = self.stub_for("$nothing") else { return Done::Exit(INIT_FAILED_STATUS) };
        for i in index + 1..count {
            let module = self.peek64(entry(i).wrapping_add(8));
            if module != 0 {
                gone.push(module);
                self.store_qword(entry(i), nothing);
                self.store_qword(entry(i).wrapping_add(8), 0);
            }
        }
        // the failed one once more, to say goodbye; the list goes on behind it
        self.store_qword(entry(index), function);
        self.store_qword(entry(index).wrapping_add(16), PROCESS_DETACH);
        self.store_qword(at.wrapping_add(0x38), 0); // LoadLibrary's result
        self.forget(&gone);
        self.late_error(INIT_FAILED);
        Done::Enter(function, at, [failed, PROCESS_DETACH, 0, 0])
    }

    /// The stub that has the DLLs attached and then jumps to the program's `entry`.
    pub(super) fn start_stub(&mut self, entry: u64) -> Result<u64, &'static str> {
        let attach = self.stub_for("$dll_init")?;
        // sub rsp, 40; mov rax, attach; call rax; add rsp, 40; mov rax, entry; jmp rax
        let mut code = Vec::from([0x48, 0x83, 0xEC, 0x28, 0x48, 0xB8]);
        code.extend_from_slice(&attach.to_le_bytes());
        code.extend_from_slice(&[0xFF, 0xD0, 0x48, 0x83, 0xC4, 0x28, 0x48, 0xB8]);
        code.extend_from_slice(&entry.to_le_bytes());
        code.extend_from_slice(&[0xFF, 0xE0]);
        self.native_stub("$start_dlls", &code)
    }

    /// The first code of a new thread (RtlUserThreadStart): with DLLs or TLS callbacks to tell, it does so; then it
    /// calls the function in RCX with the parameter in RDX.
    pub(super) fn thread_start_stub(&mut self) -> Result<u64, &'static str> {
        if self.winx.started.is_empty() {
            return self.native_stub(PLAIN_START, PLAIN_START_CODE);
        }
        let attach = self.stub_for("$thread_attach")?;
        // push rdx; push rcx; sub rsp, 40; mov rax, attach; call rax; add rsp, 40; pop rax; pop rcx; jmp rax
        let mut code = Vec::from([0x52, 0x51, 0x48, 0x83, 0xEC, 0x28, 0x48, 0xB8]);
        code.extend_from_slice(&attach.to_le_bytes());
        code.extend_from_slice(&[0xFF, 0xD0, 0x48, 0x83, 0xC4, 0x28, 0x58, 0x59, 0xFF, 0xE0]);
        self.native_stub("$thread_start", &code)
    }

    /// Takes modules out of the lists; their memory stays, so that no new DLL lies where old addresses point.
    fn forget(&mut self, gone: &[u64]) {
        self.winx.dlls.retain(|d| !gone.contains(&d.base));
        self.winx.started.retain(|n| !gone.contains(&n.module));
        self.winx.init.retain(|n| !gone.contains(&n.module));
        self.winx.quiet.retain(|m| !gone.contains(m));
        self.winx.absent.clear();
    }

    /// `FreeLibrary`: drops one reference. At the last one the DLL goes, with what only it needed; returns the detach
    /// calls of those, or None if the handle is no module.
    pub(super) fn release_library(&mut self, handle: u64) -> Option<Vec<Call>> {
        if handle == IMAGE || self.system_module(handle).is_some() {
            return Some(Vec::new());
        }
        let dll = self.winx.dlls.iter_mut().find(|d| d.base == handle)?;
        if dll.pinned || dll.refs == 0 {
            return Some(Vec::new());
        }
        dll.refs -= 1;
        let gone = unneeded(&self.winx.dlls, handle);
        let call = |n: &Notify| (n.function, [n.module, PROCESS_DETACH, 0, 0]);
        let calls = self.winx.started.iter().rev().filter(|n| gone.contains(&n.module)).map(call).collect();
        self.forget(&gone);
        Some(calls)
    }
}

/// `first` and the DLLs it needs that nothing holds any more: none that is pinned, that the program loaded itself and
/// still holds, or that a DLL which stays needs.
fn unneeded(dlls: &[Dll], first: u64) -> Vec<u64> {
    let free = |base: u64| dlls.iter().any(|d| d.base == base && !d.pinned && d.refs == 0);
    let mut gone = Vec::new();
    if free(first) {
        gone.push(first);
    }
    let mut next = 0;
    while next < gone.len() {
        let needs = dlls.iter().find(|d| d.base == gone[next]).map(|d| d.needs.clone()).unwrap_or_default();
        for base in needs {
            if !gone.contains(&base) && free(base) {
                gone.push(base);
            }
        }
        next += 1;
    }
    // what a DLL that stays needs stays too, and what that one needs
    loop {
        let held = |base: &u64| dlls.iter().any(|d| !gone.contains(&d.base) && d.needs.contains(base));
        let Some(at) = gone.iter().position(held) else { return gone };
        gone.remove(at);
    }
}

/// Checks of which DLLs go with a freed one, for `selftest`.
pub(super) fn selftest() -> bool {
    let dll = |base, refs, pinned, needs: &[u64]| Dll {
        stem: String::new(),
        base,
        path: String::new(),
        size: 0,
        exports: Vec::new(),
        names: 0,
        directory: 0..0,
        look: Default::default(),
        refs,
        pinned,
        needs: needs.to_vec(),
    };
    // 1 needs 2 and 3, 2 and 3 need 4, 2 and 4 need each other; 5 stays and needs 3; 6 is pinned
    let dlls = [
        dll(1, 0, false, &[2, 3, 6]),
        dll(2, 0, false, &[4]),
        dll(3, 0, false, &[4]),
        dll(4, 0, false, &[2]),
        dll(5, 1, false, &[3]),
        dll(6, 0, true, &[]),
    ];
    let mut gone = unneeded(&dlls[..4], 1);
    gone.sort_unstable();
    gone == [1, 2, 3, 4] && unneeded(&dlls, 1) == [1] && unneeded(&dlls, 5).is_empty()
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    match name {
        "DllInit" => p.start_dlls(rsp),
        "AttachEnd" => {
            p.winx.starting = false;
            let tid = task::current_tid();
            if let Some(at) = p.winx.late_errors.iter().rposition(|e| e.0 == tid) {
                let error = p.winx.late_errors.remove(at).1;
                p.set_error(error);
            }
            Done::Return(0)
        }
        "Nothing" => Done::Return(0),
        "ThreadAttach" => {
            let calls = p.thread_calls(THREAD_ATTACH);
            p.call_chain(rsp, &calls, Some(0))
        }
        "ThreadFinish" => Done::ThreadExit(a[0] as i32),
        "ProcessFinish" => Done::Exit(a[0] as i32),
        "DisableThreadLibraryCalls" => {
            if p.winx.dlls.iter().any(|d| d.base == a[0]) && !p.winx.quiet.contains(&a[0]) {
                p.winx.quiet.push(a[0]);
            }
            Done::Return(1)
        }
        "FreeLibrary" => match p.release_library(a[0]) {
            Some(calls) => p.call_chain(rsp, &calls, Some(1)),
            None => {
                p.set_error(126);
                Done::Return(0)
            }
        },
        "FreeLibraryAndExitThread" => {
            let calls = p.release_library(a[0]).unwrap_or_default();
            p.end_thread(rsp, a[1], calls)
        }
        _ => Done::Next,
    }
}
