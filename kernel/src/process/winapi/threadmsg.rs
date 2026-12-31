//! Messages posted to a thread (`PostThreadMessage`, `CALLBACK_THREAD` of wave output) and its `PostQuitMessage`.
//! `GetMessage` and `PeekMessage` of that thread give the messages, with no window, before those of the windows. The
//! queues have their own lock: `GetMessage` runs without the process lock.

use super::*;
use crate::sync::Lock;
use alloc::collections::{BTreeMap, VecDeque};

/// Messages that may wait for one thread; more are refused, as Windows does with a full queue. It holds what all wave
/// devices of a program can report at once, and with at most `limits::threads` live threads the total is bounded.
const WAITING: usize = 2048;
/// Sent messages one thread can be inside of that are still followed.
const SENT: usize = 64;
const WM_QUIT: u32 = 0x12;
const INVALID_THREAD_ID: u32 = 1444;
const NOT_ENOUGH_QUOTA: u32 = 1816;

#[derive(Default)]
struct Thread {
    messages: VecDeque<(u32, u64, u64)>,
    quit: Option<u32>,
    /// The window procedures this thread runs for `SendMessage`: where on the stack each call began and the thread
    /// that owns the window.
    sent: Vec<(u64, u32)>,
}

#[derive(Default)]
pub(super) struct Queue(Lock<BTreeMap<u32, Thread>>);

impl Queue {
    /// The oldest message of thread `tid` in the range `first..=last` (both 0: any; `WM_QUIT` always), as message,
    /// wparam and lparam; `remove` takes it off the queue.
    pub fn get(&self, tid: u32, (first, last): (u32, u32), remove: bool) -> Option<(u32, u64, u64)> {
        let mut threads = self.0.lock();
        let messages = &mut threads.get_mut(&tid)?.messages;
        let wanted = |m: u32| (first, last) == (0, 0) || (first..=last).contains(&m) || m == WM_QUIT;
        let at = messages.iter().position(|m| wanted(m.0))?;
        if remove { messages.remove(at) } else { messages.get(at).copied() }
    }

    /// The exit code thread `tid` asked for with `PostQuitMessage`.
    pub fn quit(&self, tid: u32) -> Option<u32> {
        self.0.lock().get(&tid)?.quit
    }
}

impl Process {
    /// `id` as a thread of this program.
    pub(super) fn thread_of_program(&self, id: u64) -> Option<u32> {
        let id = u32::try_from(id).ok()?;
        self.own.targets.ids().contains(&id).then_some(id)
    }

    /// Changes the queue of thread `tid`; what ended threads never read goes first.
    fn thread_queue<R>(&mut self, tid: u32, change: impl FnOnce(&mut Thread) -> R) -> R {
        let live = self.own.targets.ids();
        let mut threads = self.winx.thread_messages.0.lock();
        threads.retain(|id, _| live.contains(id));
        change(threads.entry(tid).or_default())
    }

    /// False if the thread's queue is full.
    pub(super) fn post_thread_message(&mut self, tid: u32, message: u32, wparam: u64, lparam: u64) -> bool {
        let posted = self.thread_queue(tid, |thread| {
            let room = thread.messages.len() < WAITING;
            if room {
                thread.messages.push_back((message, wparam, lparam));
            }
            room
        });
        if posted {
            crate::task::wake(crate::task::message_key(self.id as u32));
        }
        posted
    }

    /// A window procedure of thread `owner`'s window is about to run here, as `done` starts it. Windows would run it
    /// on that thread: what it asks of "its" thread belongs there.
    pub(super) fn note_sent(&mut self, done: &Done, owner: u32) {
        if let Some(w) = self.win32.as_mut() {
            w.mark_sent(owner);
            return;
        }
        let &Done::Enter(_, at, _) = done else { return };
        let tid = task::current_tid();
        let inside = self.winx.thread_messages.0.lock().get(&tid).is_some_and(|t| !t.sent.is_empty());
        if owner == tid && !inside {
            return;
        }
        self.thread_queue(tid, |thread| {
            // calls that began this deep or deeper are over
            thread.sent.retain(|call| call.0 > at);
            if thread.sent.len() < SENT {
                thread.sent.push((at, owner));
            }
        });
    }

    /// The window procedure whose call began at `at` returned.
    pub(super) fn sent_returned(&mut self, at: u64) {
        if let Some(thread) = self.winx.thread_messages.0.lock().get_mut(&task::current_tid()) {
            thread.sent.retain(|call| call.0 > at);
        }
    }

    /// `PostQuitMessage` with the stack at `rsp`: for the calling thread, or, inside a sent message, for the thread
    /// of the window.
    pub(super) fn post_quit(&mut self, rsp: u64, code: u32) {
        let tid = task::current_tid();
        let target = if let Some(w) = self.win32.as_ref() {
            w.sent_to().unwrap_or(tid)
        } else {
            let threads = self.winx.thread_messages.0.lock();
            let sent = threads.get(&tid).and_then(|t| t.sent.iter().rev().find(|call| rsp < call.0));
            sent.map_or(tid, |call| call.1)
        };
        self.thread_queue(target, |thread| thread.quit = Some(code));
        crate::task::wake(crate::task::message_key(self.id as u32));
    }
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    if !matches!(name, "PostThreadMessageW" | "PostThreadMessageA") {
        return Done::Next;
    }
    // a thread of another program gets nothing: programs share no message queues here
    let error = match p.thread_of_program(a[0] & 0xFFFF_FFFF) {
        Some(tid) if p.post_thread_message(tid, a[1] as u32, a[2], a[3]) => return Done::Return(1),
        Some(_) => NOT_ENOUGH_QUOTA,
        None => INVALID_THREAD_ID,
    };
    p.set_error(error);
    Done::Return(0)
}
