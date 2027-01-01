//! A driver's mappings in programs can be taken back and faulted in again, as Linux's `unmap_mapping_range` and fault
//! handlers do it. Every page of such a mapping is marked `REVOCABLE`. Without a frame behind it (`REVOKED`) its entry
//! shows the program's sink page to the kernel only, so that the program faults and a late access of the kernel does
//! no harm; the rights it had are kept in the entry. A `View` lists the entries of one mapping in one program, so that
//! the driver can change them from any thread. Entries of revocable pages are only written under `VIEWS`.

use super::devmap::{DEVICE, DEVICE_RO};
use super::dri::Faulted;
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
/// How often a page is asked for that was taken away again before it could be used, and how long the kernel waits for
/// a driver that is busy (the program's own faults wait as long as it takes, as on Linux). A handler that takes long
/// to bring a page is not held against it.
const ATTEMPTS: u32 = 64;
const BUSY_MOST_TICKS: u64 = 2 * cpu::TIMER_HZ;

/// How long the kernel goes on asking a driver for one page.
pub(super) struct Patience {
    took: u32,
    until: u64,
}

impl Patience {
    pub(super) fn new() -> Patience {
        Patience { took: 0, until: cpu::ticks() + BUSY_MOST_TICKS }
    }

    pub(super) fn goes_on(&mut self, found: Faulted) -> bool {
        match found {
            Faulted::There => {
                self.took += 1;
                self.took <= ATTEMPTS
            }
            _ => cpu::ticks() < self.until,
        }
    }
}

/// What a program's own fault in a revocable page came to.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Resolved {
    /// Go on.
    There,
    /// The driver was busy: the instruction faults again, after signals had their turn.
    Again,
    /// The program may not, or the driver has no page (the error code then says SIGBUS).
    Refused,
}

/// A page as a copy for a driver finds it (`Process::seen`).
#[cfg(feature = "linux-drivers")]
pub(super) enum Seen {
    /// The kernel's view of the byte.
    At(u64),
    /// Ask the driver (`pin` keeps the mapping while the program's lock is not held).
    Fault {
        pin: super::devmap::Pin,
        mapping: u64,
        index: u64,
    },
    No,
}

/// Runs `work` on the program's `[address, address + length)`, which the caller checked: at once and whole where no
/// driver has pages in any program, else as `held` does.
/// False if a part was left out (`held`); `fault` false: no driver is asked, as under a spin lock.
pub fn reach(
    address: u64,
    length: usize,
    write: bool,
    fault: bool,
    mut work: impl FnMut(*mut u8, usize, usize),
) -> bool {
    if LIVE.load(Ordering::Acquire) == 0 {
        work(address as *mut u8, 0, length);
        true
    } else {
        held(address, length, write, fault, work)
    }
}

/// Runs `work` for each page of the program's `[address, address + length)` with a pointer to its bytes, where a
/// driver may take pages back meanwhile: a revocable page is reached through its frame with interrupts off, so that
/// the zap's shootdown, and with it the reuse of the frame, waits until the bytes are across. A page that was taken
/// back is faulted in first (if `fault`); one that cannot be had is left out, and the result is false then. `work` gets
/// the offset and the number of bytes.
fn held(address: u64, length: usize, write: bool, fault: bool, mut work: impl FnMut(*mut u8, usize, usize)) -> bool {
    let (mut done, mut whole) = (0, true);
    while done < length {
        let at = address + done as u64;
        let here = (PAGE - at % PAGE).min((length - done) as u64) as usize;
        let page = at - at % PAGE;
        let mut patience = Patience::new();
        loop {
            let interrupts = cpu::interrupts_enabled();
            cpu::cli();
            let entry = super::space::running_entry(page);
            let revocable = entry.filter(|e| e & REVOCABLE != 0);
            let there = revocable.is_some_and(|e| e & REVOKED == 0);
            if let (Some(e), true) = (revocable, there) {
                work(phys::phys_to_virt((e & ADDRESS) + at % PAGE) as *mut u8, done, here);
            }
            if interrupts {
                cpu::sti();
            }
            if revocable.is_none() {
                work(at as *mut u8, done, here);
            }
            if there || revocable.is_none() {
                break;
            }
            if !fault || !interrupts || !patience.goes_on(Faulted::There) || !refault(page, write) {
                whole = false;
                break;
            }
        }
        done += here;
    }
    whole
}

/// Faults in a page of the calling program, under its lock.
fn refault(page: u64, write: bool) -> bool {
    let Some(p) = current() else { return false };
    let mut found = false;
    while !p.with_own(|p| found = p.access(page, write).is_some()) {
        task::yield_now();
    }
    found
}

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
/// How many views there are: without any, no kernel copy needs `held`.
static LIVE: AtomicUsize = AtomicUsize::new(0);

/// One mapping of a driver's buffer in one program; gone when dropped.
pub(super) struct View(u64);

impl Drop for View {
    fn drop(&mut self) {
        VIEWS.lock().remove(&self.0);
        LIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

impl View {
    fn new(mapping: u64, sink: u64, slots: Vec<*mut u64>) -> View {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        VIEWS.lock().insert(id, Shape { mapping, sink, slots });
        LIVE.fetch_add(1, Ordering::AcqRel);
        View(id)
    }

    /// Which pages of the mapping the program still has through this view.
    fn kept(&self) -> Option<Vec<bool>> {
        let views = VIEWS.lock();
        let slots = &views.get(&self.0)?.slots;
        let mut kept = Vec::new();
        kept.try_reserve_exact(slots.len()).ok()?;
        kept.extend(slots.iter().map(|s| !s.is_null()));
        Some(kept)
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
    /// A view of the revocable pages at `start`, which `mapping` backs. A fork passes its parent's view: a page the
    /// parent gave up (another mapping lies there, perhaps of another buffer) is not this mapping's in the child.
    pub(super) fn view_of(&mut self, mapping: u64, start: u64, pages: u64, parent: Option<&View>) -> Option<Arc<View>> {
        let kept = match parent {
            Some(parent) => Some(parent.kept()?),
            None => None,
        };
        let mut slots = Vec::new();
        slots.try_reserve_exact(pages as usize).ok()?;
        for i in 0..pages {
            let slot = self.entry(start + i * PAGE, false).ok().flatten();
            // SAFETY: an entry of this process's tables
            let mine = slot.filter(|&s| unsafe { *s } & REVOCABLE != 0);
            let mine = mine.filter(|_| kept.as_ref().is_none_or(|k| k.get(i as usize) == Some(&true)));
            slots.push(mine.unwrap_or(core::ptr::null_mut()));
        }
        Some(Arc::new(View::new(mapping, self.space.sink, slots)))
    }

    /// Asks the driver for the page at `page` again.
    fn fault_in(&mut self, page: u64) -> Faulted {
        let Some((mapping, index)) = self.driver_page(page) else { return Faulted::Nothing };
        let found = super::dri::fault(mapping, index);
        // a CPU may still translate the page to the sink
        cpu::tlb::shootdown();
        found
    }

    /// The entry of the user page at `page` if it gives the access (`write`) as it is. `Err(true)`: a driver took the
    /// page back and may be asked for it.
    fn entry_for(&mut self, page: u64, write: bool) -> Result<u64, bool> {
        let needed = PRESENT | USER | if write { WRITABLE } else { 0 };
        let Ok(Some(slot)) = self.entry(page, false) else { return Err(false) };
        // SAFETY: an entry of this process's tables
        let entry = unsafe { *slot };
        if entry & REVOKED == 0 {
            return if entry & needed == needed { Ok(entry) } else { Err(false) };
        }
        Err(entry & NONE == 0 && !(write && entry & HAD_WRITE == 0))
    }

    /// `entry_for`, asking a driver for a page that was taken away.
    pub(super) fn access(&mut self, page: u64, write: bool) -> Option<u64> {
        let mut patience = Patience::new();
        loop {
            match self.entry_for(page, write) {
                Ok(entry) => return Some(entry),
                Err(false) => return None,
                Err(true) => {}
            }
            match self.fault_in(page) {
                Faulted::Nothing => return None,
                found if !patience.goes_on(found) => return None,
                Faulted::Again => self.wait_unlocked(),
                Faulted::There => {}
            }
        }
    }

    /// Lets others run with the program's lock given up: what keeps a driver busy may be waiting for it.
    fn wait_unlocked(&self) {
        let own = self.own.clone();
        let me = task::current_tid();
        let mine = me != 0 && own.holder.load(Ordering::Relaxed) == me;
        if mine {
            own.unlock();
        }
        task::yield_now();
        if mine {
            own.lock();
        }
    }

    /// `access` without asking a driver: what is needed for that, if the page was taken away.
    #[cfg(feature = "linux-drivers")]
    pub(super) fn seen(&mut self, address: u64, write: bool) -> Seen {
        if !self.user_address(address) {
            return Seen::No;
        }
        self.grow_stack(address);
        let page = address & !(PAGE - 1);
        match self.entry_for(page, write) {
            // a driver may take a revocable page back at any time, except while this thread is its processor
            Ok(e) if e & REVOCABLE != 0 && !super::dri::holds_processor() => Seen::No,
            Ok(e) => Seen::At(phys::phys_to_virt((e & ADDRESS) + address % PAGE)),
            Err(true) => match (self.pin_of(page), self.driver_page(page)) {
                (Some(pin), Some((mapping, index))) => Seen::Fault { pin, mapping, index },
                _ => Seen::No,
            },
            Err(false) => Seen::No,
        }
    }

    /// A page fault of the program in a revocable page. `None`: not one.
    pub(super) fn revocable_fault(&mut self, address: u64, error: &mut u64) -> Option<Resolved> {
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
            return Some(if allowed { Resolved::There } else { Resolved::Refused });
        }
        if entry & NONE != 0 || write && entry & HAD_WRITE == 0 || fetch && entry & HAD_EXECUTE == 0 {
            return Some(Resolved::Refused);
        }
        Some(match self.fault_in(page) {
            Faulted::There => Resolved::There,
            Faulted::Again => Resolved::Again,
            Faulted::Nothing => {
                *error |= NO_PAGE;
                Resolved::Refused
            }
        })
    }
}
