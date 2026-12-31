//! Threads. `spawn` starts one, `join` waits for it and returns what it returned.

use crate::alloc::alloc::{alloc, dealloc};
use crate::alloc::boxed::Box;
use crate::alloc::sync::Arc;
use crate::sys::{self, Result, number};
use core::alloc::Layout;
use core::arch::asm;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, Ordering};

const STACK_SIZE: usize = 256 * 1024;
/// VM, FS, FILES, SIGHAND, THREAD, SYSVSEM, PARENT_SETTID, CHILD_CLEARTID.
const FLAGS: u64 = 0x100 | 0x200 | 0x400 | 0x800 | 0x1_0000 | 0x4_0000 | 0x10_0000 | 0x20_0000;

pub fn yield_now() {
    sys::call(24, [0; 6]);
}

/// What the thread and its handle share.
struct Packet<T> {
    /// The thread's id while it runs; the kernel makes it 0 when it has ended.
    running: AtomicU32,
    result: UnsafeCell<Option<T>>,
}

// SAFETY: `result` is written by the thread before it ends and read only after that.
unsafe impl<T: Send> Sync for Packet<T> {}
// SAFETY: as above.
unsafe impl<T: Send> Send for Packet<T> {}

pub struct JoinHandle<T> {
    packet: Arc<Packet<T>>,
    stack: *mut u8,
}

impl<T> JoinHandle<T> {
    fn wait(&self) {
        loop {
            let id = self.packet.running.load(Ordering::Acquire);
            if id == 0 {
                return;
            }
            let word = self.packet.running.as_ptr() as u64;
            sys::call(number::FUTEX, [word, 0, id as u64, 0, 0, 0]); // wait while the word is the id
        }
    }

    /// Waits for the thread to end.
    pub fn join(mut self) -> T {
        self.wait();
        // SAFETY: the thread has ended: nobody else reads or writes the result, and its stack is unused.
        let result = unsafe { (*self.packet.result.get()).take() };
        unsafe { dealloc(self.stack, stack_layout()) };
        self.stack = core::ptr::null_mut();
        result.expect("the thread stored its result")
    }
}

impl<T> Drop for JoinHandle<T> {
    fn drop(&mut self) {
        // a thread that nobody joins keeps its stack and packet until the program ends
        if !self.stack.is_null() {
            core::mem::forget(Arc::clone(&self.packet));
        }
    }
}

fn stack_layout() -> Layout {
    Layout::from_size_align(STACK_SIZE, 16).expect("a valid layout")
}

type Task = Box<dyn FnOnce() + Send>;

extern "C" fn run(task: *mut Task) -> ! {
    // SAFETY: `spawn` made it with `Box::into_raw` and gave it to this thread only.
    let task: Task = *unsafe { Box::from_raw(task) }; // the outer box is freed here: this function does not return
    task();
    loop {
        sys::call(number::EXIT, [0; 6]); // this thread only
    }
}

/// Runs `work` on a new thread. Fails when there is no memory or the program has too many threads.
pub fn spawn<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<JoinHandle<T>> {
    let packet = Arc::new(Packet { running: AtomicU32::new(0), result: UnsafeCell::new(None) });
    let theirs = Arc::clone(&packet);
    let task: Task = Box::new(move || {
        let value = work();
        // SAFETY: only this thread writes, and `join` reads after it has ended.
        unsafe { *theirs.result.get() = Some(value) };
    });
    // SAFETY: the layout has a size.
    let stack = unsafe { alloc(stack_layout()) };
    if stack.is_null() {
        return Err(sys::Error(12));
    }
    let task = Box::into_raw(Box::new(task));
    let word = packet.running.as_ptr() as u64;
    let result: i64;
    // SAFETY: the new thread starts after `syscall` with rax 0 on its own stack and only calls `run`, which does not
    // return; r12 and r13 are copied to it.
    unsafe {
        asm!(
            "syscall",
            "test rax, rax",
            "jnz 2f",
            "mov rdi, r12",
            "call r13",
            "ud2",
            "2:",
            inlateout("rax") number::CLONE => result,
            in("rdi") FLAGS, in("rsi") stack.add(STACK_SIZE) as u64 & !15, in("rdx") word, in("r10") word,
            in("r8") 0u64, in("r12") task, in("r13") run as extern "C" fn(*mut Task) -> !,
            out("rcx") _, out("r11") _,
        );
    }
    if result < 0 {
        // SAFETY: no thread was started: both are still ours.
        unsafe {
            drop(Box::from_raw(task));
            dealloc(stack, stack_layout());
        }
        return Err(sys::Error(-result as i32));
    }
    Ok(JoinHandle { packet, stack })
}
