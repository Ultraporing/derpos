//! What Linux's DRM drivers ask of the program that called them (lx/derp.h): its memory and its descriptors. They run
//! inside the program's system call, on the modules' processor, and give that up while they wait for the program's
//! lock, so that the holder of the lock can call into the drivers.

use super::dri::DriFile;
use super::{devmap, mm, revoke, *};

const PAGE_BYTES: u64 = PAGE;

/// Runs `work` on the calling thread's program with its lock held; `none` for a thread without one.
fn with<R>(none: R, work: impl FnOnce(&mut Process) -> R) -> R {
    mm::with_mm(0, none, work)
}

/// Copies between the memory of `mm`'s program at `user` and the kernel's at `kernel`, page by page through the
/// frames; the number of bytes not copied, because the program has no such memory (with that right). A page a driver
/// took back is asked for with the program's lock given up, as Linux's fault handlers drop `mmap_lock`: whoever holds
/// a lock the handler takes may be waiting for this one. Not asked for if `fault` is 0 (page faults disabled).
fn copy(mm: u64, user: u64, kernel: *mut u8, length: u64, to_user: bool, fault: u32) -> u64 {
    let mut done = 0;
    let mut patience = revoke::Patience::new();
    let mut last = u64::MAX;
    while done < length {
        let wanted = mm::with_mm(mm, None, |p| {
            while done < length {
                let at = user.checked_add(done)?;
                let chunk = (PAGE_BYTES - at % PAGE_BYTES).min(length - done);
                match p.seen(at, to_user) {
                    revoke::Seen::At(seen) => {
                        // SAFETY: the frame's place in the physical map for the rest of its page; the other side is
                        // the driver's buffer of `length` bytes
                        unsafe {
                            let (there, here) = (seen as *mut u8, kernel.add(done as usize));
                            let (from, to) = if to_user { (here, there) } else { (there, here) };
                            core::ptr::copy(from, to, chunk as usize);
                        }
                        done += chunk;
                    }
                    revoke::Seen::Fault { pin, mapping, index } => return Some((pin, mapping, index)),
                    revoke::Seen::No => return None,
                }
            }
            None
        });
        let Some((_pin, mapping, index)) = wanted.filter(|_| fault != 0) else { break };
        if last != done {
            (last, patience) = (done, revoke::Patience::new());
        }
        let found = super::dri::fault(mapping, index);
        match found {
            super::dri::Faulted::Nothing => break,
            _ if !patience.goes_on(found) => break,
            // the one that keeps the driver busy may need the processor
            super::dri::Faulted::Again => crate::lx::released(task::yield_now),
            // a CPU may still translate the page to the sink
            super::dri::Faulted::There => _ = cpu::tlb::shootdown(),
        }
    }
    length - done
}

extern "sysv64" fn dk_copy_in(mm: u64, to: *mut u8, from: u64, length: u64, fault: u32) -> u64 {
    copy(mm, from, to, length, false, fault)
}

extern "sysv64" fn dk_copy_out(mm: u64, to: u64, from: *const u8, length: u64, fault: u32) -> u64 {
    copy(mm, to, from.cast_mut(), length, true, fault)
}

/// A mapping a driver made by itself (lx/gpu/usermap.c), shown in the program: shared, read and write.
extern "sysv64" fn dk_user_map(mapping: u64, pages: u64, address: u64) -> i64 {
    let mapping = crate::lx::dri::Mapping::adopt(mapping, pages);
    with(-14, |p| {
        const SHARED: u64 = 1;
        const FIXED: u64 = 0x10;
        let flags = if address == 0 { SHARED } else { SHARED | FIXED };
        if !p.may_map_device(address, flags, pages) {
            return -12; // ENOMEM
        }
        p.map_device(address, flags, 3, true, devmap::Backing::Driver(mapping))
    })
}

/// `vmf_insert_pfn`: programs that fault page `index` of `mapping` see this frame (with its caching in the low bits).
extern "sysv64" fn dk_view_insert(mapping: u64, index: u64, frame: u64) {
    revoke::insert(mapping, index, frame, crate::paging::caching_bits(frame & 3));
}

/// `unmap_mapping_range`: the pages leave every program that has them.
extern "sysv64" fn dk_view_zap(mapping: u64, first: u64, count: u64) {
    revoke::zap(mapping, first, count);
}

extern "sysv64" fn dk_fd_reserve(flags: u32) -> i32 {
    with(-9, |p| {
        let free = p.files.iter().position(Option::is_none).unwrap_or(p.files.len());
        let descriptor = p.add_dri(DriFile::reserved(task::current_tid() as u64), free);
        // not through `close_on_exec`, to which a reserved number is no file
        if descriptor >= 0 && flags as u64 & O_CLOEXEC != 0 {
            p.cloexec.insert(descriptor as u64);
        }
        descriptor as i32
    })
}

/// The slot of a descriptor this thread has reserved.
fn reserved(p: &mut Process, descriptor: u32) -> Option<usize> {
    let slot = (descriptor as usize).checked_sub(3)?;
    let file = p.files.get(slot)?.as_ref()?;
    let thread = task::current_tid() as u64;
    matches!(&file.special, Some(fds::Special::Dri(d)) if d.reserved_by(thread)).then_some(slot)
}

extern "sysv64" fn dk_fd_install(descriptor: u32, pointer: u64, writable: u32, inode: u64) -> i32 {
    with(-9, |p| match reserved(p, descriptor).and_then(|slot| p.files[slot].as_mut()) {
        Some(file) => {
            file.special = Some(fds::Special::Dri(Arc::new(DriFile::adopted(pointer, writable != 0, inode))));
            0
        }
        None => -9,
    })
}

extern "sysv64" fn dk_fd_release(descriptor: u32) {
    with((), |p| {
        if let Some(slot) = reserved(p, descriptor) {
            p.files[slot] = None;
            p.cloexec.remove(&(descriptor as u64));
        }
    })
}

extern "sysv64" fn dk_fd_file(descriptor: u32) -> u64 {
    with(0, |p| p.dri_of(descriptor.into()).map_or(0, |file| file.pointer()))
}

/// Closes a descriptor of a driver's file, as `close` does; 0 or -EBADF.
extern "sysv64" fn dk_fd_close(descriptor: u32) -> i32 {
    with(-9, |p| if p.dri_of(descriptor.into()).is_some() { p.close(descriptor.into()) as i32 } else { -9 })
}

/// The first descriptor at or above `from` that is a driver's file, or -1.
extern "sysv64" fn dk_fd_next(from: u32) -> i32 {
    with(-1, |p| {
        let end = p.files.len() as u64 + 3;
        (u64::from(from)..end).find(|&fd| p.dri_of(fd).is_some()).map_or(-1, |fd| fd as i32)
    })
}

/// Runs `work` with the kernel's view of the calling program's page at `address` (writable if asked), under its lock.
pub fn with_page<R>(mm: u64, address: u64, write: bool, work: impl FnOnce(u64) -> Option<R>) -> Option<R> {
    mm::with_mm(mm, None, |p| {
        // driver memory cannot be pinned (Linux: EFAULT for PFN mappings)
        let page = p.mapped(address & !(PAGE - 1))?;
        if page & revoke::REVOCABLE != 0 {
            return None;
        }
        p.translate(address, write).and_then(work)
    })
}

/// GPU memory the calling program asks for. The count is its own `Arc`, handed to the object that holds the memory,
/// which can outlive the program.
extern "sysv64" fn dk_charge(bytes: u64) -> u64 {
    let Some(p) = current() else { return 0 };
    let limit = crate::limits::program_memory().saturating_sub(p.own.pages.load(Ordering::Relaxed) as u64 * PAGE);
    let take = |used: u64| used.checked_add(bytes).filter(|&n| n <= limit);
    match p.own.gpu.try_update(Ordering::AcqRel, Ordering::Acquire, take) {
        Ok(_) => Arc::into_raw(p.own.gpu.clone()) as u64,
        Err(_) => u64::MAX,
    }
}

extern "sysv64" fn dk_uncharge(account: u64, bytes: u64) {
    if account != 0 {
        // SAFETY: from `dk_charge`, given back once
        let used = unsafe { Arc::from_raw(account as *const AtomicU64) };
        used.fetch_sub(bytes, Ordering::AcqRel);
    }
}

extern "sysv64" fn dk_interrupted() -> u32 {
    let Some(p) = current() else { return 0 };
    if p.shared.kill.load(Ordering::Acquire) || p.own.exiting.load(Ordering::Acquire) {
        2
    } else {
        p.interrupted().into()
    }
}

pub fn address(name: &str) -> Option<u64> {
    Some(match name {
        "dk_copy_in" => dk_copy_in as *const () as u64,
        "dk_copy_out" => dk_copy_out as *const () as u64,
        "dk_fd_reserve" => dk_fd_reserve as *const () as u64,
        "dk_user_map" => dk_user_map as *const () as u64,
        "dk_view_insert" => dk_view_insert as *const () as u64,
        "dk_view_zap" => dk_view_zap as *const () as u64,
        "dk_mm_current" => mm::dk_mm_current as *const () as u64,
        "dk_mm_set" => mm::dk_mm_set as *const () as u64,
        "dk_mm_pages" => mm::dk_mm_pages as *const () as u64,
        "dk_mm_lock" => mm::dk_mm_lock as *const () as u64,
        "dk_mm_unlock" => mm::dk_mm_unlock as *const () as u64,
        "dk_fd_install" => dk_fd_install as *const () as u64,
        "dk_fd_release" => dk_fd_release as *const () as u64,
        "dk_fd_file" => dk_fd_file as *const () as u64,
        "dk_fd_close" => dk_fd_close as *const () as u64,
        "dk_fd_next" => dk_fd_next as *const () as u64,
        "dk_charge" => dk_charge as *const () as u64,
        "dk_uncharge" => dk_uncharge as *const () as u64,
        "dk_interrupted" => dk_interrupted as *const () as u64,
        _ => return None,
    })
}
