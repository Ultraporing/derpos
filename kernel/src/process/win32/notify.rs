//! The `DllMain` and TLS callback calls of a 32 bit program. The program's code (`start.rs`) asks for one call after
//! the other and makes it; the lists are kept here, one per thread and nested, since a `DllMain` may load libraries.
//! All of it runs under the loader lock. It also lets go of DLLs nothing holds any more (`FreeLibrary`, a failed
//! load).

use super::*;
use alloc::collections::VecDeque;

/// The `DllMain` reasons.
pub(super) const PROCESS_DETACH: u8 = 0;
pub(super) const PROCESS_ATTACH: u8 = 1;
pub(super) const THREAD_ATTACH: u8 = 2;
pub(super) const THREAD_DETACH: u8 = 3;
/// STATUS_DLL_INIT_FAILED, ERROR_DLL_INIT_FAILED
const INIT_FAILED: u32 = 0xC000_0142;
const FAILED: u32 = 1114;
/// The most lists a thread has at once: each is a call of the program that is not over yet, so only window procedures
/// that send themselves messages without end (and forged calls) come near it. One more ends the program.
const NESTED: usize = 256;
/// STATUS_STACK_OVERFLOW
const TOO_DEEP: u32 = 0xC000_00FD;

struct Call {
    function: u32,
    module: u32,
    reason: u8,
    reserved: u8,
    /// A `DllMain` at process attach: FALSE makes the load fail.
    checked: bool,
}

/// One list of calls and what comes after it.
#[derive(Default)]
pub(super) struct Op {
    calls: VecDeque<Call>,
    /// What the function that made the list returns, and the last error it then sets (0: none).
    pub(super) result: u32,
    pub(super) error: u32,
    /// The module a `LoadLibrary` asked for, 0 else.
    root: u32,
    /// The start of the program.
    start: bool,
    /// The call that was handed out last was checked, and the module and reason of it.
    checked: bool,
    current: Option<(u32, u8)>,
    /// The detach calls of `ExitProcess`, with its code.
    exit: Option<u32>,
    /// What goes when the calls are done.
    dead: Vec<u32>,
    /// Window and timer procedures to call: the function and its four arguments.
    procedures: VecDeque<[u32; 5]>,
    /// The function returns what the last call returned.
    last_is_result: bool,
    /// The thread of the window if the procedures run for a sent message, else 0.
    sent_to: u32,
    /// The list that was one too many: asking for its calls ends the program.
    too_deep: bool,
}

impl Win32 {
    /// The TLS callbacks and then the entry point of the module at `base` (the program, or a DLL).
    fn calls(&self, base: u32, reason: u8, reserved: u8, threads: bool) -> Vec<Call> {
        let call = |function, checked| Call { function, module: base, reason, reserved, checked };
        if base == self.image {
            return self.callbacks.iter().map(|&f| call(f, false)).collect();
        }
        let Some(m) = self.loader.index(base).map(|i| &self.loader.modules[i]) else { return Vec::new() };
        let mut list: Vec<Call> = m.callbacks.iter().map(|&f| call(f, false)).collect();
        if m.entry != 0 && !(threads && m.quiet) {
            list.push(call(m.entry, reason == PROCESS_ATTACH));
        }
        list
    }

    /// The process attach calls of the DLLs that have none listed yet.
    fn attach_list(&mut self, reserved: u8) -> VecDeque<Call> {
        let mut list = VecDeque::new();
        for base in self.loader.order.clone() {
            let Some(i) = self.loader.index(base) else { continue };
            let m = &mut self.loader.modules[i];
            if !m.queued && !m.dying {
                m.queued = true;
                list.extend(self.calls(base, PROCESS_ATTACH, reserved, false));
            }
        }
        list
    }

    /// The calls of the modules `wanted` names that have started, in the order of attaching, or the reverse to detach.
    fn started(&self, reason: u8, reserved: u8, wanted: impl Fn(&dlls::Module) -> bool) -> VecDeque<Call> {
        let threads = matches!(reason, THREAD_ATTACH | THREAD_DETACH);
        let started = |base: &&u32| {
            self.loader.index(**base).map(|i| &self.loader.modules[i]).is_some_and(|m| m.started && wanted(m))
        };
        let mut list: VecDeque<Call> =
            self.loader.order.iter().filter(started).flat_map(|&b| self.calls(b, reason, reserved, threads)).collect();
        list.extend(self.calls(self.image, reason, reserved, threads).into_iter().filter(|_| reason != PROCESS_ATTACH));
        if matches!(reason, PROCESS_DETACH | THREAD_DETACH) {
            list.make_contiguous().reverse();
        }
        list
    }

    fn push(&mut self, op: Op) -> bool {
        let tid = task::current_tid();
        let at = match self.ops.iter().position(|o| o.0 == tid) {
            Some(at) => at,
            None => {
                self.ops.push((tid, Vec::new()));
                self.ops.len() - 1
            }
        };
        let depth = self.ops[at].1.len();
        if depth < NESTED {
            self.ops[at].1.push(op);
        } else if depth == NESTED {
            // the caller's code goes through a list in any case: it must not find an outer one
            self.ops[at].1.push(Op { too_deep: true, ..Op::default() });
        }
        depth < NESTED
    }

    /// The list of the start of the program: its DLLs, then its own TLS callbacks.
    pub(super) fn begin_start(&mut self) -> bool {
        let mut calls = self.attach_list(1);
        calls.extend(self.calls(self.image, PROCESS_ATTACH, 0, false));
        self.push(Op { calls, start: true, ..Op::default() })
    }

    pub(super) fn begin_thread(&mut self, reason: u8) -> bool {
        // what a thread that starts hears of: every DLL that is initialized
        let calls = self.started(reason, 0, |m| !m.dying);
        self.push(Op { calls, ..Op::default() })
    }

    pub(super) fn begin_exit(&mut self, code: u32) -> bool {
        let calls = self.started(PROCESS_DETACH, 1, |m| !m.dying);
        self.push(Op { calls, exit: Some(code), ..Op::default() })
    }

    /// The list of a `LoadLibrary` that found the module at `root`.
    pub(super) fn begin_load(&mut self, root: u32) -> bool {
        let calls = self.attach_list(0);
        if let Some(i) = self.loader.index(root) {
            self.loader.modules[i].refs = self.loader.modules[i].refs.saturating_add(1);
        }
        self.push(Op { calls, root, result: root, ..Op::default() })
    }

    /// Changes what the list made last returns.
    pub(super) fn answer_with(&mut self, result: u32, error: u32) {
        let tid = task::current_tid();
        if let Some(op) = self.ops.iter_mut().find(|o| o.0 == tid).and_then(|o| o.1.last_mut()) {
            (op.result, op.error) = (result, error);
        }
    }

    /// A list without calls: the function returns `result` and sets `error`.
    pub(super) fn begin_answer(&mut self, result: u32, error: u32) -> bool {
        self.push(Op { result, error, ..Op::default() })
    }

    /// The window procedures a function of user32 is to call (`winapi`: `call_chain`); it returns `result`, or what
    /// the last of them did.
    pub(in crate::process) fn queue_procedures(&mut self, calls: &[(u64, [u64; 4])], result: Option<u64>) {
        let procedures =
            calls.iter().map(|&(f, [a, b, c, d])| [f as u32, a as u32, b as u32, c as u32, d as u32]).collect();
        let last_is_result = result.is_none();
        self.push(Op { procedures, result: result.unwrap_or(0) as u32, last_is_result, ..Op::default() });
    }

    /// The lists the calling thread is in.
    pub(super) fn depth(&self) -> usize {
        let tid = task::current_tid();
        self.ops.iter().find(|o| o.0 == tid).map_or(0, |o| o.1.len())
    }

    /// The list listed last ends with this error.
    pub(in crate::process) fn fail_after(&mut self, error: u32) {
        let tid = task::current_tid();
        if let Some(op) = self.ops.iter_mut().find(|o| o.0 == tid).and_then(|o| o.1.last_mut()) {
            op.error = error;
        }
    }

    /// The procedures listed last run for a message sent to a window of thread `owner`.
    pub(in crate::process) fn mark_sent(&mut self, owner: u32) {
        let tid = task::current_tid();
        if let Some(op) = self.ops.iter_mut().find(|o| o.0 == tid).and_then(|o| o.1.last_mut()) {
            op.sent_to = owner;
        }
    }

    /// The thread of the window whose sent message the calling thread is inside of.
    pub(in crate::process) fn sent_to(&self) -> Option<u32> {
        let tid = task::current_tid();
        let (_, lists) = self.ops.iter().find(|o| o.0 == tid)?;
        lists.iter().rev().map(|op| op.sent_to).find(|&owner| owner != 0)
    }

    /// The DLLs that nothing holds any more.
    fn unheld(&self) -> Vec<u32> {
        let modules = &self.loader.modules;
        let mut live: Vec<u32> = modules.iter().filter(|m| m.pinned || m.refs > 0).map(|m| m.base).collect();
        let mut next = 0;
        while next < live.len() {
            for &need in self.loader.index(live[next]).map_or(&[][..], |i| &modules[i].needs) {
                if !live.contains(&need) {
                    live.push(need);
                }
            }
            next += 1;
        }
        modules.iter().filter(|m| !m.dying && !live.contains(&m.base)).map(|m| m.base).collect()
    }

    /// The detach calls of what nothing holds any more; those DLLs are gone for every search.
    fn sweep(&mut self) -> (Vec<u32>, VecDeque<Call>) {
        let dead = self.unheld();
        let calls = self.started(PROCESS_DETACH, 0, |m| dead.contains(&m.base));
        // the program's own callbacks come with a list of all that started: they are not wanted here
        let calls = calls.into_iter().filter(|c| c.module != self.image).collect();
        for m in &mut self.loader.modules {
            m.dying |= dead.contains(&m.base);
        }
        (dead, calls)
    }

    /// `FreeLibrary`; false if there is no such module.
    pub(super) fn begin_free(&mut self, base: u32) -> bool {
        let exiting = self.shared.exiting.load(Ordering::Acquire) != 0;
        let Some(i) = self.loader.index(base).filter(|&i| !self.loader.modules[i].dying) else { return false };
        let module = &mut self.loader.modules[i];
        let (mut dead, mut calls) = Default::default();
        // at the end of the process nothing goes any more
        if !exiting && module.refs > 0 {
            module.refs -= 1;
            (dead, calls) = self.sweep();
        }
        self.push(Op { calls, dead, result: 1, ..Op::default() })
    }

    /// The load of the module at `root` failed: its reference goes, and nothing keeps it, also not a forwarder.
    fn release_root(&mut self, root: u32) {
        if let Some(i) = self.loader.index(root) {
            self.loader.modules[i].refs = self.loader.modules[i].refs.saturating_sub(1);
        }
        for m in &mut self.loader.modules {
            m.needs.retain(|&b| b != root);
        }
    }

    /// The `DllMain` of `op` said no: what only this load holds is detached and goes.
    fn refuse(&mut self, op: &mut Op) {
        // what was not called yet starts with a later load, if something else holds it
        for call in op.calls.drain(..) {
            if let Some(i) = self.loader.index(call.module) {
                let m = &mut self.loader.modules[i];
                m.queued &= m.started;
            }
        }
        self.release_root(op.root);
        (op.dead, op.calls) = self.sweep();
        (op.result, op.error) = (0, FAILED);
    }

    /// The next call of the calling thread's list, as the function and four arguments (`DllMain`: module, reason,
    /// reserved and one it does not have); else the list's end.
    /// `last` is what the call before returned.
    fn next(&mut self, last: u32) -> Result<Result<[u32; 5], Op>, i32> {
        let tid = task::current_tid();
        let done = Op { result: 0, ..Op::default() };
        let Some(at) = self.ops.iter().position(|o| o.0 == tid) else { return Ok(Err(done)) };
        let Some(mut op) = self.ops[at].1.pop() else { return Ok(Err(done)) };
        if op.too_deep {
            return Err(TOO_DEEP as i32);
        }
        if core::mem::take(&mut op.checked) && last == 0 {
            if op.start {
                return Err(INIT_FAILED as i32);
            }
            self.refuse(&mut op);
        }
        op.current = None;
        while let Some(call) = op.calls.pop_front() {
            if call.module != self.image {
                let Some(i) = self.loader.index(call.module) else { continue };
                let m = &mut self.loader.modules[i];
                // one that was freed in the meantime is not initialized any more
                if m.dying && call.reason != PROCESS_DETACH {
                    continue;
                }
                m.started |= call.reason == PROCESS_ATTACH;
            }
            op.checked = call.checked;
            op.current = Some((call.module, call.reason));
            let words = [call.function, call.module, call.reason as u32, call.reserved as u32, 0];
            self.ops[at].1.push(op);
            return Ok(Ok(words));
        }
        if let Some(words) = op.procedures.pop_front() {
            self.ops[at].1.push(op);
            return Ok(Ok(words));
        }
        if op.last_is_result {
            op.result = last;
        }
        Ok(Err(op))
    }

    /// Takes out the calling thread's newest list, whose running call an exception left. What was not called yet
    /// starts with a later load. After an attach call the load has failed: its module is not initialized, the load's
    /// reference goes, and so does what nothing holds and never started (what did start goes with a later
    /// `FreeLibrary`, with its detach calls). Returns the modules to unload and the exit code if these were the
    /// calls of `ExitProcess`.
    fn abandon(&mut self) -> (Vec<u32>, Option<u32>) {
        let tid = task::current_tid();
        let lists = self.ops.iter_mut().find(|o| o.0 == tid);
        let Some(op) = lists.and_then(|o| o.1.pop()) else { return (Vec::new(), None) };
        for call in &op.calls {
            if let Some(i) = self.loader.index(call.module) {
                let m = &mut self.loader.modules[i];
                m.queued &= m.started;
            }
        }
        let mut dead = op.dead;
        if let Some((module, PROCESS_ATTACH)) = op.current {
            if let Some(i) = self.loader.index(module) {
                let m = &mut self.loader.modules[i];
                (m.queued, m.started) = (false, false);
            }
            self.release_root(op.root);
            let unstarted = |base: &u32| self.loader.index(*base).is_some_and(|i| !self.loader.modules[i].started);
            dead.extend(self.unheld().into_iter().filter(unstarted));
        }
        (dead, op.exit)
    }

    /// Drops the lists of a thread that ends.
    pub(super) fn forget_thread(&mut self, tid: u32) {
        self.ops.retain(|o| o.0 != tid);
    }
}

impl Process {
    /// `DROP_CALLS`: an exception unwinds past the calls of the newest list. Err ends the program: it left the
    /// detach calls of `ExitProcess`, which there is no going back from.
    pub(super) fn drop_calls(&mut self) -> Result<u64, i32> {
        let (dead, exit) = self.win32.as_mut().map_or_else(Default::default, Win32::abandon);
        if let Some(code) = exit {
            return Err(code as i32);
        }
        if !dead.is_empty() {
            self.unload(&dead);
        }
        Ok(0)
    }

    /// `NEXT_CALL`: `esp` holds what the call before returned; the next one is written there (1), or the list's result
    /// behind it (0). Err ends the program.
    pub(super) fn next_call(&mut self, esp: u64) -> Result<u64, i32> {
        const GONE: i32 = 255;
        if !self.accessible(BASE + esp, 20, true) {
            return Err(GONE);
        }
        let last = self.peek32(BASE + esp);
        let Some(w) = self.win32.as_mut() else { return Err(GONE) };
        let next = w.next(last).inspect_err(|&code| {
            if code == TOO_DEEP as i32 {
                let text = "\nthe Windows program nests its calls too deeply\n";
                console::print_for(self.output_terminal, text);
            }
        })?;
        match next {
            Ok(words) => {
                for (i, word) in words.iter().enumerate() {
                    self.store_dword(BASE + esp + i as u64 * 4, *word);
                }
                Ok(1)
            }
            Err(op) => {
                if !op.dead.is_empty() {
                    self.unload(&op.dead);
                }
                if op.error != 0 {
                    self.set_error(op.error);
                    calls::keep_error(self);
                }
                self.store_dword(BASE + esp + 4, op.result);
                Ok(0)
            }
        }
    }

    /// Takes the DLLs at these bases out of the program.
    fn unload(&mut self, gone: &[u32]) {
        let Some(w) = self.win32.as_mut() else { return };
        let modules = w.loader.modules.iter().filter(|m| gone.contains(&m.base));
        let ranges: Vec<(u64, u64)> = modules.clone().map(|m| (m.base as u64, m.size as u64)).collect();
        let slots: Vec<usize> = modules.filter_map(|m| m.tls).collect();
        w.loader.remove(gone);
        w.loader.absent.clear();
        for (base, size) in ranges {
            // the addresses are not given to `VirtualAlloc`: they are the loader's
            self.release(BASE + base, size.div_ceil(PAGE));
        }
        self.drop_tls(|extra| slots.contains(&extra.slot));
        if let Some(w) = self.win32.as_mut() {
            for slot in slots {
                w.tls[slot] = None;
            }
        }
    }

    /// Gives back the thread local storage that was made for a DLL loaded while the program ran.
    pub(super) fn drop_tls(&mut self, which: impl Fn(&ExtraTls) -> bool) {
        let Some(w) = self.win32.as_mut() else { return };
        let (gone, kept): (Vec<ExtraTls>, Vec<ExtraTls>) =
            core::mem::take(&mut w.extra_tls).into_iter().partition(which);
        w.extra_tls = kept;
        for extra in gone {
            self.unmap(extra.at, extra.pages);
        }
    }

    /// Gives every thread there is its block of the thread local storage in `slot`.
    pub(super) fn add_tls(&mut self, slot: usize) -> Option<()> {
        let w = self.win32.as_ref()?;
        let template = w.tls.get(slot)?.clone()?;
        // (the environment block, the array of the thread)
        let first = (BASE + TEB, BASE + start::TLS_AREA);
        let threads: Vec<(u64, u64)> =
            core::iter::once(first).chain(w.threads.iter().map(|t| (t.teb, t.teb + threads::BLOCK))).collect();
        let pages = (template.len() as u64).max(1).div_ceil(PAGE);
        for (teb, array) in threads {
            let at = self.mmap(0, pages * PAGE, 3, 0x22, u64::MAX, 0);
            if at < 0 {
                return None;
            }
            let at = at as u64;
            self.win32.as_mut()?.extra_tls.push(ExtraTls { teb, slot, at, pages });
            self.copy_out(at, &template).ok()?;
            // a thread that gave its array away has none
            let _ = self.copy_out(array + slot as u64 * 4, &((at - BASE) as u32).to_le_bytes());
        }
        Some(())
    }
}

/// A block of thread local storage that is not part of its thread's mapping.
pub(super) struct ExtraTls {
    /// The environment block of its thread, at the kernel's address.
    pub teb: u64,
    pub slot: usize,
    at: u64,
    pages: u64,
}
