//! Messages posted to a thread (`PostThreadMessage`, `CALLBACK_THREAD` of wave output) and its `PostQuitMessage`.
//! `GetMessage` and `PeekMessage` of that thread give the messages, with no window, before those of the windows. The
//! queues have their own lock: `GetMessage` runs without the process lock.

use super::*;
use crate::sync::Lock;
use alloc::collections::{BTreeMap, VecDeque};

/// Messages that may wait for one thread; more are refused, as Windows does with a full queue. It holds what all wave
/// devices of a program can report at once, and with at most `THREAD_LIMIT` live threads the total is bounded.
const WAITING: usize = 2048;
const WM_QUIT: u32 = 0x12;
const INVALID_THREAD_ID: u32 = 1444;
const NOT_ENOUGH_QUOTA: u32 = 1816;

#[derive(Default)]
struct Thread {
    messages: VecDeque<(u32, u64, u64)>,
    quit: Option<u32>,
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

    /// `PostQuitMessage`: for the calling thread only.
    pub(super) fn post_quit(&mut self, code: u32) {
        self.thread_queue(task::current_tid(), |thread| thread.quit = Some(code));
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
