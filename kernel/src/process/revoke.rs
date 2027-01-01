//! A driver's mappings in programs can be taken back and faulted in again, as Linux's `unmap_mapping_range` and fault
//! handlers do it. Every page of such a mapping is marked `REVOCABLE`. Without a frame behind it (`REVOKED`) its entry
//! shows the program's sink page to the kernel only, so that the program faults and a late access of the kernel does
//! no harm; the rights it had are kept in the entry. A `View` lists the entries of one mapping in one program, so that
//! the driver can change them from any thread. Entries of revocable pages are only written under `VIEWS`.

use super::devmap::{DEVICE, DEVICE_RO};
use super::space::leaf;
use super::*;
use alloc::collections::BTreeMap;

pub(super) const REVOKED: u64 = 1 << 55;
pub(super) const REVOCABLE: u64 = 1 << 56;
const HAD_WRITE: u64 = 1 << 57;
const HAD_EXECUTE: u64 = 1 << 58;
/// What stays in an entry whatever is behind it.
const KEPT: u64 = KEY | DEVICE | DEVICE_RO | REVOCABLE;
/// A bit of a page fault's error code the CPU never sets: the driver had no page for the address (SIGBUS).
pub(super) const NO_PAGE: u64 = 1 << 40;
/// How often a page is asked for that was taken away again before it could be used.
const ATTEMPTS: u32 = 64;

struct Shape {
    mapping: u64,
    /// The program's sink page, which its revoked entries show.
    sink: u64,
    /// One entry for each page; null once the program no longer has the page.
    slots: Vec<*mut u64>,
}

// SAFETY: the pointers are into a program's page tables, which live at least as long as its views
unsafe impl Send for Shape {}

static VIEWS: Lock<BTreeMap<u64, Shape>> = Lock::new(BTreeMap::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

/// One mapping of a driver's buffer in one program; gone when dropped.
pub(super) struct View(u64);

impl Drop for View {
    fn drop(&mut self) {
        VIEWS.lock().remove(&self.0);
    }
}

impl View {
    fn new(mapping: u64, sink: u64, slots: Vec<*mut u64>) -> View {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        VIEWS.lock().insert(id, Shape { mapping, sink, slots });
        View(id)
    }

    /// The pages `[first, first + count)` of the mapping are no longer the program's.
    pub(super) fn forget(&self, first: u64, count: u64) {
        if let Some(shape) = VIEWS.lock().get_mut(&self.0) {
            let end = (first.saturating_add(count)).min(shape.slots.len() as u64);
            for slot in first..end {
                shape.slots[slot as usize] = core::ptr::null_mut();
            }
        }
    }
}

/// The revoked form of `entry`, which shows `sink`.
pub(super) fn revoked(entry: u64, sink: u64) -> u64 {
    let rights = if entry & REVOKED != 0 {
        entry & (NONE | HAD_WRITE | HAD_EXECUTE)
    } else if entry & NONE != 0 {
        NONE
    } else {
        let write = if entry & WRITABLE != 0 { HAD_WRITE } else { 0 };
        write | if entry & NO_EXECUTE == 0 { HAD_EXECUTE } else { 0 }
    };
    sink | PRESENT | WRITABLE | NO_EXECUTE | EXACT | REVOKED | entry & KEPT | rights
}

/// The entry that shows `frame` with the rights the revoked `entry` remembers.
fn live(entry: u64, frame: u64, caching: u64) -> u64 {
    let protection = match entry {
        e if e & NONE != 0 => 0,
        e => 1 | if e & HAD_WRITE != 0 { 2 } else { 0 } | if e & HAD_EXECUTE != 0 { 4 } else { 0 },
    };
    leaf(frame, protection) | entry & KEPT | caching
}

/// mprotect of a revocable page at `slot`: one write, not torn by the driver's.
pub(super) fn set_rights(slot: *mut u64, protection: u64, key: Option<u64>) {
    let _views = VIEWS.lock();
    // SAFETY: an entry of the calling process's tables
    let entry = unsafe { *slot };
    let key = key.map_or(entry & KEY, |key| key << 59);
    let protection = if entry & DEVICE_RO != 0 { protection & !2 } else { protection };
    let kept = super::devmap::kept_bits(entry) & !KEY | key;
    let new = if entry & REVOKED != 0 {
        revoked(leaf(entry & ADDRESS, protection) | kept, entry & ADDRESS)
    } else {
        leaf(entry & ADDRESS, protection) | kept
    };
    // SAFETY: as above
    unsafe { *slot = new }
}

/// The driver put `frame` (with its caching in `bits`) into page `index` of `mapping`: every program that lacks the
/// page gets it.
#[cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]
pub(super) fn insert(mapping: u64, index: u64, frame: u64, caching: u64) {
    let mut views = VIEWS.lock();
    for shape in views.values_mut().filter(|s| s.mapping == mapping) {
        let Some(&slot) = shape.slots.get(index as usize).filter(|s| !s.is_null()) else { continue };
        // SAFETY: a live view's entry
        unsafe {
            if *slot & REVOKED != 0 {
                *slot = live(*slot, frame & ADDRESS, caching);
            }
        }
    }
}

/// Takes pages `[first, first + count)` of `mapping` out of every program. When this returns, no CPU reaches the
/// frames through them any more.
#[cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]
pub(super) fn zap(mapping: u64, first: u64, count: u64) {
    let mut any = false;
    {
        let mut views = VIEWS.lock();
        for shape in views.values_mut().filter(|s| s.mapping == mapping) {
            let end = first.saturating_add(count).min(shape.slots.len() as u64);
            any = true;
            for &slot in shape.slots[(first.min(end) as usize)..end as usize].iter().filter(|s| !s.is_null()) {
                // SAFETY: a live view's entry
                unsafe {
                    if *slot & REVOKED == 0 {
                        *slot = revoked(*slot, shape.sink);
                    }
                }
            }
        }
    }
    if any {
        while !cpu::tlb::shootdown() {
            task::yield_now();
        }
    }
}

impl Process {
    /// A view of the revocable pages at `start`, which `mapping` backs.
    pub(super) fn view_of(&mut self, mapping: u64, start: u64, pages: u64) -> Option<Arc<View>> {
        let mut slots = Vec::new();
        slots.try_reserve_exact(pages as usize).ok()?;
        for i in 0..pages {
            let slot = self.entry(start + i * PAGE, false).ok().flatten();
            // SAFETY: an entry of this process's tables
            let mine = slot.filter(|&s| unsafe { *s } & REVOCABLE != 0);
            slots.push(mine.unwrap_or(core::ptr::null_mut()));
        }
        Some(Arc::new(View::new(mapping, self.space.sink, slots)))
    }

    /// Asks the driver for the page at `page` again; false if it has none.
    fn fault_in(&mut self, page: u64) -> bool {
        let Some((mapping, index)) = self.driver_page(page) else { return false };
        let found = super::dri::fault(mapping, index);
        // a CPU may still translate the page to the sink
        cpu::tlb::shootdown();
        found
    }

    /// The entry of the user page at `page` that gives the program the access (`write`), asking a driver for it if its
    /// page was taken away.
    pub(super) fn access(&mut self, page: u64, write: bool) -> Option<u64> {
        let needed = PRESENT | USER | if write { WRITABLE } else { 0 };
        for _ in 0..ATTEMPTS {
            // SAFETY: an entry of this process's tables
            let entry = unsafe { *self.entry(page, false).ok()?? };
            if entry & REVOKED == 0 {
                return (entry & needed == needed).then_some(entry);
            }
            if entry & NONE != 0 || write && entry & HAD_WRITE == 0 || !self.fault_in(page) {
                return None;
            }
        }
        None
    }

    /// A page fault of the program in a revocable page. `None`: not one. `Some(true)`: go on. `Some(false)`: the
    /// program may not, or the driver has no page (the error code then says SIGBUS).
    pub(super) fn revocable_fault(&mut self, address: u64, error: &mut u64) -> Option<bool> {
        if !self.user_address(address) || *error & 32 != 0 {
            return None;
        }
        let page = address & !(PAGE - 1);
        // SAFETY: an entry of this process's tables
        let entry = unsafe { *self.entry(page, false).ok()?? };
        if entry & REVOCABLE == 0 || entry & RETIRED != 0 {
            return None;
        }
        let (write, fetch) = (*error & 2 != 0, *error & 16 != 0);
        if entry & REVOKED == 0 {
            // installed by another thread after this one faulted
            let allowed = entry & USER != 0 && (!write || entry & WRITABLE != 0) && !(fetch && entry & NO_EXECUTE != 0);
            if allowed {
                cpu::tlb::flush_local(page, 1);
            }
            return Some(allowed);
        }
        if entry & NONE != 0 || write && entry & HAD_WRITE == 0 || fetch && entry & HAD_EXECUTE == 0 {
            return Some(false);
        }
        if self.fault_in(page) {
            return Some(true);
        }
        *error |= NO_PAGE;
        Some(false)
    }
}
