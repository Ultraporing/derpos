//! Vectored exception handlers: `AddVectoredExceptionHandler` and `AddVectoredContinueHandler`. They see an exception
//! before the frame based handlers (the continue handlers when execution is about to go on). The two lists are fixed
//! tables of atomics, so that adding, removing and walking need no lock: a thread that faults inside a handler must
//! never wait for a lock the interrupted code holds.

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use super::Pointers;
use super::context::Context;
use super::dispatch::Record;

/// How many handlers of each kind a program may have.
const SLOTS: usize = 64;
/// A slot that is being filled: not a handler, and not free.
const CLAIMED: usize = 1;
const CONTINUE_EXECUTION: i32 = -1;

type Handler = unsafe extern "system" fn(*const Pointers) -> i32;

struct Slot {
    handler: AtomicUsize,
    /// The place in the list: handlers run from the lowest key up; "first" takes a key below all others.
    key: AtomicU64,
}

struct List {
    slots: [Slot; SLOTS],
    front: AtomicU64,
    back: AtomicU64,
}

impl List {
    const fn new() -> List {
        const EMPTY: Slot = Slot { handler: AtomicUsize::new(0), key: AtomicU64::new(0) };
        List { slots: [EMPTY; SLOTS], front: AtomicU64::new(1 << 63), back: AtomicU64::new(1 << 63) }
    }

    /// Puts a handler in the list; the handle is the address of its slot. Null if the list is full or the handler is no
    /// code address.
    fn add(&self, first: bool, handler: usize) -> *mut u8 {
        if handler <= CLAIMED {
            return core::ptr::null_mut();
        }
        for slot in &self.slots {
            if slot.handler.compare_exchange(0, CLAIMED, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
                let key = if first {
                    self.front.fetch_sub(1, Ordering::Relaxed) - 1
                } else {
                    self.back.fetch_add(1, Ordering::Relaxed)
                };
                slot.key.store(key, Ordering::Relaxed);
                slot.handler.store(handler, Ordering::Release); // from here on the walk sees it
                return (slot as *const Slot).cast_mut().cast();
            }
        }
        core::ptr::null_mut()
    }

    /// Takes the handler of this handle out; 1 if there was one. A handle that is no slot of this list is refused.
    fn remove(&self, handle: *mut u8) -> u32 {
        let start = self.slots.as_ptr() as usize;
        let at = (handle as usize).wrapping_sub(start);
        if at >= SLOTS * size_of::<Slot>() || at % size_of::<Slot>() != 0 {
            return 0;
        }
        let slot = &self.slots[at / size_of::<Slot>()];
        let was = slot.handler.load(Ordering::Acquire);
        if was <= CLAIMED {
            return 0;
        }
        u32::from(slot.handler.compare_exchange(was, 0, Ordering::AcqRel, Ordering::Relaxed).is_ok())
    }

    /// Calls the handlers in order until one answers "continue execution" (-1): true then.
    fn run(&self, record: *mut Record, context: *mut Context) -> bool {
        let pointers = Pointers { record, context };
        let mut after = None;
        // a handler that removes itself or adds one while the list is walked is fine: each step looks for the next key
        for _ in 0..SLOTS {
            let next = self
                .slots
                .iter()
                .filter(|s| s.handler.load(Ordering::Acquire) > CLAIMED)
                .map(|s| (s.key.load(Ordering::Relaxed), s))
                .filter(|(key, _)| after.is_none_or(|last| *key > last))
                .min_by_key(|(key, _)| *key);
            let Some((key, slot)) = next else { return false };
            after = Some(key);
            let handler = slot.handler.load(Ordering::Acquire);
            if handler > CLAIMED {
                let call: Handler = unsafe { core::mem::transmute(handler) };
                if unsafe { call(&pointers) } == CONTINUE_EXECUTION {
                    return true;
                }
            }
        }
        false
    }
}

static EXCEPTION: List = List::new();
static CONTINUE: List = List::new();

/// The first pass starts here: true if a vectored handler said to go on at `context`.
pub fn run_exception(record: *mut Record, context: *mut Context) -> bool {
    EXCEPTION.run(record, context)
}

/// Execution is about to go on at `context`: the continue handlers see it.
pub fn run_continue(record: *mut Record, context: *mut Context) {
    CONTINUE.run(record, context);
}

#[unsafe(no_mangle)]
pub extern "system" fn AddVectoredExceptionHandler(first: u32, handler: usize) -> *mut u8 {
    EXCEPTION.add(first != 0, handler)
}

#[unsafe(no_mangle)]
pub extern "system" fn RemoveVectoredExceptionHandler(handle: *mut u8) -> u32 {
    EXCEPTION.remove(handle)
}

#[unsafe(no_mangle)]
pub extern "system" fn AddVectoredContinueHandler(first: u32, handler: usize) -> *mut u8 {
    CONTINUE.add(first != 0, handler)
}

#[unsafe(no_mangle)]
pub extern "system" fn RemoveVectoredContinueHandler(handle: *mut u8) -> u32 {
    CONTINUE.remove(handle)
}
