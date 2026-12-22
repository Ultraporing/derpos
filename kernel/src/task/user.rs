//! What the running user mode thread has: process, thread id, segment bases, page tables.

use super::load_root;
use super::rq::with_local;
use super::thread::User;
use crate::cpu;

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
    with_user(|u| u.clear_tid = address);
}

pub fn clear_tid() -> u64 {
    with_user(|u| u.clear_tid).unwrap_or(0)
}

pub fn fs_base() -> u64 {
    with_user(|u| u.fs_base).unwrap_or(0)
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

pub fn gs_base() -> u64 {
    with_user(|u| u.gs_base).unwrap_or(0)
}

pub fn set_gs_base(value: u64) {
    with_user(|u| u.gs_base = value);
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
