//! What the running user mode thread has: process, thread id, segment bases, page tables.

use super::load_root;
use super::rq::with_local;
use super::thread::User;
use super::vector::VectorState;
use crate::cpu::{self, features};
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};

fn with_user<R>(act: impl FnOnce(&mut User) -> R) -> Option<R> {
    with_local(|rq, _| unsafe { (*rq.current).user.as_deref_mut().map(act) }).flatten()
}

/// The `process` value of the running user thread, or 0.
pub fn current_process() -> usize {
    with_user(|u| u.process).unwrap_or(0)
}

/// The thread id of the running user thread.
pub fn current_tid() -> u32 {
    with_user(|u| u.tid).unwrap_or(0)
}

/// Where the running thread wants a 0 written when it ends (0: nowhere).
pub fn set_clear_tid(address: u64) {
    with_user(|u| {
        u.clear_tid = address;
        super::control::register(u.process, u.tid, address, &u.control);
    });
}

pub fn clear_tid() -> u64 {
    with_user(|u| u.clear_tid).unwrap_or(0)
}

pub fn fs_base() -> u64 {
    let live = |u: &mut User| u.compat_root == 0 && features::fsgsbase();
    with_user(|u| if live(u) { features::read_fs_base() } else { u.fs_base }).unwrap_or(0)
}

/// Switches the running user thread to other page tables (after `execve`).
pub fn set_root(root: u64) {
    with_user(|u| u.root = root);
    load_root(root);
}

pub fn set_fs_base(value: u64) {
    with_user(|u| u.fs_base = value);
    cpu::set_fs_base(value);
}

/// The storage segment of the running 32 bit thread.
pub fn set_tls(descriptor: u64) {
    with_local(|rq, cpu| {
        // SAFETY: the running thread of this CPU, whose queue is locked
        if let Some(user) = unsafe { (*rq.current).user.as_deref_mut() } {
            user.tls = descriptor;
            cpu::set_tls_slot(cpu, descriptor);
        }
    });
}

/// Where the running Windows thread's environment block is; a program that moves its GS base does not move it.
pub fn gs_base() -> u64 {
    with_user(|u| u.teb).unwrap_or(0)
}

pub fn set_gs_base(value: u64) {
    with_user(|u| (u.gs_base, u.teb) = (value, value));
    cpu::set_gs_base(value);
}

/// The signals the running user thread has blocked (0 for a kernel thread).
pub fn blocked_signals() -> u64 {
    with_user(|u| u.blocked).unwrap_or(0)
}

pub fn set_blocked_signals(mask: u64) {
    with_user(|u| u.blocked = mask);
}

/// Loads FS and GS of the running 32 bit thread; a selector that is not one of its own becomes null.
pub fn set_selectors(selectors: [u16; 2]) {
    with_local(|rq, cpu| {
        // SAFETY: the running thread of this CPU, whose queue is locked
        if let Some(user) = unsafe { (*rq.current).user.as_deref_mut() } {
            cpu::load_segments(cpu, user.tls, selectors);
        }
    });
}

/// The thread storage descriptor and the FS and GS selectors of the running 32 bit thread.
pub fn segments32() -> (u64, [u16; 2]) {
    (with_user(|u| u.tls).unwrap_or(0), cpu::segments())
}

/// After `execve` of a 32 bit program: the running thread gets the new page tables of both views and no thread storage.
pub fn set_views32(root: u64, compat_root: u64) {
    with_local(|rq, cpu| {
        // SAFETY: the running thread of this CPU, whose queue is locked
        let current = unsafe { &mut *rq.current };
        if let Some(user) = current.user.as_deref_mut() {
            (user.root, user.compat_root, user.tls, user.selectors) = (root, compat_root, 0, [0; 2]);
            cpu::set_user_mode(cpu, current.stack as u64, Some((root, compat_root)));
            cpu::load_segments(cpu, 0, [0; 2]);
        }
    });
    load_root(root);
}

/// What a new thread of `process` takes over from the running one: its data selectors (`inherit`: clone and fork) and
/// the permissions for optional state, which the threads of one process share and fork copies.
pub(super) fn heritage(process: usize, inherit: bool) -> ([u16; 4], Arc<AtomicU64>) {
    let found = with_user(|u| {
        let data = if inherit { cpu::data_selectors() } else { [0; 4] };
        let permitted = if u.process == process {
            u.permitted.clone()
        } else {
            Arc::new(AtomicU64::new(if inherit { u.permitted.load(Ordering::Relaxed) } else { 0 }))
        };
        (data, permitted)
    });
    found.unwrap_or_default()
}

/// An area for the registers of the running thread, sized as its own.
pub fn vector_state() -> Option<VectorState> {
    let full = with_user(|u| u.fpu.is_full()).unwrap_or(false);
    VectorState::sized(full, permitted_state())
}

/// The XCR0 components the running program may use: all but the optional ones it did not ask for.
pub fn permitted_state() -> u64 {
    let asked = with_user(|u| u.permitted.load(Ordering::Relaxed)).unwrap_or(0);
    cpu::xsave_mask() & !features::dynamic_mask() | asked
}

/// Allows the running process the optional components of `mask`.
pub fn permit_state(mask: u64) {
    with_user(|u| u.permitted.fetch_or(mask & features::dynamic_mask(), Ordering::Relaxed));
}

/// The #NM of a first use: if the process may, the thread gets an area with room for everything and the instruction
/// runs again. Interrupts are off, the thread came from user mode.
pub fn grant_dynamic_state() -> bool {
    let what = features::take_xfd_fault() & features::dynamic_mask();
    if what == 0 || permitted_state() & what != what {
        return false;
    }
    cpu::sti();
    let room = VectorState::with_room(true);
    cpu::cli();
    let Some(mut room) = room else { return false };
    with_local(|rq, cpu| {
        // SAFETY: the running thread of this CPU, whose queue is locked
        if let Some(user) = unsafe { (*rq.current).user.as_deref_mut() } {
            features::set_xfd(cpu, 0);
            room.save(); // the registers as they are: the thread's own, with no tiles in use
            core::mem::swap(&mut user.fpu, &mut room);
        }
    });
    true // the old area is freed here, outside the lock
}

/// `execve`: the new program starts with initial registers and without permissions.
pub fn reset_vector_state() {
    let mut fresh = VectorState::new();
    with_local(|rq, cpu| {
        // SAFETY: the running thread of this CPU, whose queue is locked
        if let Some(user) = unsafe { (*rq.current).user.as_deref_mut() } {
            core::mem::swap(&mut user.fpu, &mut fresh);
            features::set_xfd(cpu, user.fpu.xfd());
            user.fpu.restore();
            user.permitted = Arc::new(AtomicU64::new(0));
            user.data = [0; 4];
        }
    });
    cpu::load_data_selectors([0; 4]);
}
