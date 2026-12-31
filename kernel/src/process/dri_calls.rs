//! What Linux's DRM drivers ask of the program that called them (lx/derp.h): its memory and its descriptors. They run
//! inside the program's system call, on the modules' processor, and give that up while they wait for the program's
//! lock, so that the holder of the lock can call into the drivers.

use super::dri::DriFile;
use super::*;

const PAGE_BYTES: u64 = PAGE;

/// Runs `work` on the calling thread's program with its lock held; `none` for a thread without one.
fn with<R>(none: R, work: impl FnOnce(&mut Process) -> R) -> R {
    let Some(process) = current() else { return none };
    let own = process.own.clone();
    if !own.try_lock() {
        crate::lx::released(|| own.lock());
    }
    let result = work(process);
    own.unlock();
    result
}

/// Copies between the program's memory at `user` and the kernel's at `kernel`, page by page through the frames; the
/// number of bytes not copied, because the program has no such memory (with that right).
fn copy(user: u64, kernel: *mut u8, length: u64, to_user: bool) -> u64 {
    with(length, |p| {
        let mut done = 0;
        while done < length {
            let Some(at) = user.checked_add(done) else { break };
            let chunk = (PAGE_BYTES - at % PAGE_BYTES).min(length - done);
            let Some(seen) = p.translate(at, to_user) else { break };
            // SAFETY: `translate` gives the frame's place in the physical map for the rest of its page; the other
            // side is the driver's buffer of `length` bytes
            unsafe {
                let (there, here) = (seen as *mut u8, kernel.add(done as usize));
                let (from, to) = if to_user { (here, there) } else { (there, here) };
                core::ptr::copy(from, to, chunk as usize);
            }
            done += chunk;
        }
        length - done
    })
}

extern "sysv64" fn dk_copy_in(to: *mut u8, from: u64, length: u64) -> u64 {
    copy(from, to, length, false)
}

extern "sysv64" fn dk_copy_out(to: u64, from: *const u8, length: u64) -> u64 {
    copy(to, from.cast_mut(), length, true)
}

extern "sysv64" fn dk_fd_reserve(flags: u32) -> i32 {
    with(-9, |p| {
        let free = p.files.iter().position(Option::is_none).unwrap_or(p.files.len());
        let descriptor = p.add_dri(DriFile::reserved(), free);
        p.close_on_exec(descriptor, flags as u64 & O_CLOEXEC != 0) as i32
    })
}

/// The reserved slot of a descriptor, if it still is one.
fn reserved(p: &mut Process, descriptor: u32) -> Option<usize> {
    let slot = (descriptor as usize).checked_sub(3)?;
    let file = p.files.get(slot)?.as_ref()?;
    matches!(&file.special, Some(fds::Special::Dri(d)) if d.is_reserved()).then_some(slot)
}

extern "sysv64" fn dk_fd_install(descriptor: u32, pointer: u64) -> i32 {
    with(-9, |p| match reserved(p, descriptor).and_then(|slot| p.files[slot].as_mut()) {
        Some(file) => {
            file.special = Some(fds::Special::Dri(Arc::new(DriFile::adopted(pointer))));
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
        "dk_fd_install" => dk_fd_install as *const () as u64,
        "dk_fd_release" => dk_fd_release as *const () as u64,
        "dk_fd_file" => dk_fd_file as *const () as u64,
        "dk_interrupted" => dk_interrupted as *const () as u64,
        _ => return None,
    })
}
