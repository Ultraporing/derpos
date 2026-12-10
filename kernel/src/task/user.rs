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

pub fn gs_base() -> u64 {
    with_user(|u| u.gs_base).unwrap_or(0)
}

pub fn set_gs_base(value: u64) {
    with_user(|u| u.gs_base = value);
    cpu::set_gs_base(value);
}
