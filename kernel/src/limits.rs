//! Limits derived from the installed RAM (#330): no fixed sizes of a few MiB. Each bound exists only so that a hostile
//! program cannot use up the memory the kernel needs, and so it scales with the machine. The per program memory can be
//! granted (`limits program`).

use core::sync::atomic::{AtomicU64, Ordering};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// Bytes a program may have, as granted; 0: the default.
static GRANTED: AtomicU64 = AtomicU64::new(0);

fn total() -> u64 {
    crate::mem::stats().1 as u64
}

/// What programs cannot take from `total` bytes of RAM: the kernel's own allocations have no way to fail gracefully.
pub fn reserve_of(total: usize) -> usize {
    (total as u64 / 32).clamp(32 * MIB, GIB) as usize
}

/// The memory one program may have if nothing else was granted: three quarters of the RAM.
fn default_program(total: u64) -> u64 {
    (total / 4 * 3).max((512 * MIB).min(total))
}

/// The most bytes one program may have.
pub fn program_memory() -> u64 {
    match GRANTED.load(Ordering::Relaxed) {
        0 => default_program(total()),
        bytes => bytes,
    }
}

/// `program_memory` in 4 KiB pages.
pub fn program_pages() -> usize {
    (program_memory() / 4096) as usize
}

/// Sets the memory one program may have (None: the default again), at most all of the RAM.
pub fn grant(bytes: Option<u64>) {
    GRANTED.store(bytes.map_or(0, |b| b.clamp(MIB, total())), Ordering::Relaxed);
}

/// Threads of one process. Each has a kernel stack of 512 KiB: all of them take at most 1/32 of the RAM.
pub fn threads() -> u32 {
    (total() / (16 * MIB)).clamp(256, 8192) as u32
}

/// Whether a process with `live` threads may start another.
pub fn thread_room(live: u32) -> bool {
    live < threads() && crate::mem::spare() as u64 >= 8 * MIB
}

/// Open files (and sockets) of one process. The top keeps the Windows handles below the next kind of handle.
pub fn open_files() -> usize {
    (total() / (2 * MIB)).clamp(1024, 65533) as usize
}

/// All files of one run's `/tmp` together, as Linux sizes a tmpfs.
pub fn tmp_bytes() -> usize {
    (total() / 2) as usize
}

/// The files and folders in `/tmp`.
pub fn tmp_nodes() -> usize {
    (total() / 16384).clamp(1024, 1 << 20) as usize
}

/// Descriptors under way over Unix sockets (SCM_RIGHTS), in all runs.
pub fn passed_descriptors() -> usize {
    (total() / (16 * MIB)).clamp(256, 4096) as usize
}

/// Wayland clients at a time: each may keep some hundred KiB of the kernel's memory waiting.
pub fn wayland_clients() -> usize {
    (total() / (64 * MIB)).clamp(16, 128) as usize
}

/// The names in `/dev/shm`.
pub fn shm_names() -> usize {
    (total() / (16 * MIB)).clamp(64, 4096) as usize
}

/// The pixels of one program's windows or bitmaps.
pub fn pixels() -> usize {
    (total() / 64).max(24 * MIB) as usize
}
