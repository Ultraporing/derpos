//! The memory of a program as Linux's drivers know it: an `mm_struct` of the layer (lx/gpu/mm.c) for each program
//! that calls into a driver. Drivers are told before pages of it go (mmu notifiers), find its pages (`hmm_range_fault`)
//! and reach it from their threads (`kthread_use_mm`). The process lock is Linux's `mmap_lock` here.

use super::*;

#[cfg(feature = "linux-drivers")]
use alloc::collections::BTreeMap;

/// The programs that have an `mm_struct`, by its address.
#[cfg(feature = "linux-drivers")]
static MMS: Lock<BTreeMap<u64, Weak<Own>>> = Lock::new(BTreeMap::new());

impl Process {
    /// Runs `work`, which takes pages from `[start, start + pages)` or rights from them, between the drivers' mmu
    /// notifier calls. The frames are the program's until this returns.
    pub(super) fn invalidating<R>(&mut self, start: u64, pages: u64, work: impl FnOnce(&mut Process) -> R) -> R {
        let mm = self.own.mm.load(Ordering::Acquire);
        if mm == 0 || pages == 0 {
            return work(self);
        }
        let end = start.saturating_add(pages.saturating_mul(PAGE));
        let told = super::dri::invalidate_start(mm, start, end);
        let result = work(self);
        if told {
            super::dri::invalidate_end(mm, start, end);
        }
        result
    }

    /// The address space ends (the program, or `execve`): the drivers let go of all of it.
    pub(super) fn end_mm(&mut self) {
        let mm = self.own.mm.swap(0, Ordering::AcqRel);
        if mm == 0 {
            return;
        }
        #[cfg(feature = "linux-drivers")]
        MMS.lock().remove(&mm);
        // a program that is ended by the kernel gets here with interrupts off; the drivers may sleep
        let interrupts = cpu::interrupts_enabled();
        cpu::sti();
        super::dri::mm_gone(mm);
        if !interrupts {
            cpu::cli();
        }
    }
}

/// Runs `work` on the program whose memory `mm` is, with its lock held; `mm` 0: the calling thread's program. `none`
/// if there is no such program, or this thread holds its lock already.
#[cfg(feature = "linux-drivers")]
pub(super) fn with_mm<R>(mm: u64, none: R, work: impl FnOnce(&mut Process) -> R) -> R {
    let own = if mm == 0 { current().map(|p| p.own.clone()) } else { MMS.lock().get(&mm).and_then(Weak::upgrade) };
    let Some(own) = own else { return none };
    // kernel threads (tid 0, which also says "nobody") never come here holding it
    let me = task::current_tid();
    if me != 0 && own.holder.load(Ordering::Relaxed) == me {
        return none;
    }
    if !own.try_lock() {
        crate::lx::released(|| own.lock());
    }
    let address = own.address.load(Ordering::Acquire);
    let there = address != 0 && !own.ended.load(Ordering::Acquire);
    let same = mm == 0 || own.mm.load(Ordering::Acquire) == mm;
    // SAFETY: as `with_program` (procmem.rs): a process whose address is set stays while its lock is held
    let result = if there && same { work(unsafe { &mut *(address as *mut Process) }) } else { none };
    own.unlock();
    result
}

/// The programs whose lock a driver holds (`dk_mm_lock`), by their `mm_struct`.
#[cfg(feature = "linux-drivers")]
static LOCKED: Lock<BTreeMap<u64, Arc<Own>>> = Lock::new(BTreeMap::new());

/// Takes the lock of the program whose memory `mm` is (Linux: its `mmap_lock` for writing): no pages of it go, and no
/// notifier call is half done, until `dk_mm_unlock`. Nothing if there is no such program or this thread has it.
#[cfg(feature = "linux-drivers")]
pub(super) extern "sysv64" fn dk_mm_lock(mm: u64) {
    let Some(own) = MMS.lock().get(&mm).and_then(Weak::upgrade) else { return };
    let me = task::current_tid();
    if me != 0 && own.holder.load(Ordering::Relaxed) == me {
        return;
    }
    if !own.try_lock() {
        crate::lx::released(|| own.lock());
    }
    LOCKED.lock().insert(mm, own);
}

#[cfg(feature = "linux-drivers")]
pub(super) extern "sysv64" fn dk_mm_unlock(mm: u64) {
    if let Some(own) = LOCKED.lock().remove(&mm) {
        own.unlock();
    }
}

#[cfg(feature = "linux-drivers")]
pub(super) extern "sysv64" fn dk_mm_current() -> u64 {
    current().map_or(0, |p| p.own.mm.load(Ordering::Acquire))
}

/// The calling program's memory is `mm` from now on; -1 if it has one or there is no program.
#[cfg(feature = "linux-drivers")]
pub(super) extern "sysv64" fn dk_mm_set(mm: u64) -> i32 {
    let Some(p) = current() else { return -1 };
    if p.own.mm.compare_exchange(0, mm, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return -1;
    }
    MMS.lock().insert(mm, Arc::downgrade(&p.own));
    0
}

/// `dk_mm_pages`: what a caller wants of a page, and what it is told (lx/derp.h).
#[cfg(feature = "linux-drivers")]
const WANT: u64 = 1;
#[cfg(feature = "linux-drivers")]
const WANT_WRITE: u64 = 2;
#[cfg(feature = "linux-drivers")]
const THERE: u64 = 1;
#[cfg(feature = "linux-drivers")]
const MAY_WRITE: u64 = 2;

/// For each of the `count` pages from `address` of `mm`: `wants` holds what is wanted, and gets the frame with
/// `THERE` and `MAY_WRITE`, or 0. Driver memory has no frames to hand out (as Linux's PFN mappings). 0, or -EFAULT for
/// a wanted page that is not there, -EPERM for one that may not be written, -ENOMEM.
#[cfg(feature = "linux-drivers")]
pub(super) extern "sysv64" fn dk_mm_pages(
    mm: u64,
    address: u64,
    count: u64,
    wants: *mut u64,
    struct_size: usize,
) -> i64 {
    if mm == 0 || struct_size > 256 || address % PAGE != 0 || count > 512 {
        return EFAULT;
    }
    // SAFETY: the layer passes `count` words
    let wants = unsafe { core::slice::from_raw_parts_mut(wants, count as usize) };
    with_mm(mm, EFAULT, |p| {
        for (i, word) in wants.iter_mut().enumerate() {
            let want = core::mem::take(word);
            let Some(at) = address.checked_add(i as u64 * PAGE) else { return EFAULT };
            if want & WANT != 0 {
                p.grow_stack(at);
            }
            let entry = p.mapped(at).filter(|e| e & (PRESENT | USER) == PRESENT | USER && e & revoke::REVOCABLE == 0);
            let Some(entry) = entry else {
                if want & WANT != 0 {
                    return EFAULT;
                }
                continue;
            };
            let writable = entry & WRITABLE != 0;
            if want & WANT_WRITE != 0 && !writable {
                return -1; // EPERM, as a write fault in a read-only area
            }
            let frame = entry & ADDRESS;
            let first = crate::paging::VMEMMAP + frame / PAGE * struct_size as u64;
            if !crate::paging::back_vmemmap(first, first + struct_size as u64) {
                return ENOMEM;
            }
            *word = frame | THERE | if writable { MAY_WRITE } else { 0 };
        }
        0
    })
}
