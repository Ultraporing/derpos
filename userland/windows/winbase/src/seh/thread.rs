//! What exception handling keeps for each thread. It lies in the thread environment block, in the fields Windows
//! leaves to user mode code (User32Reserved, 0xE8), so that it needs no allocation and no lock.

use core::arch::asm;

use super::cxx::Active;
use super::dispatch::Record;

#[repr(C)]
pub struct State {
    /// The catch block that runs now, linked to the ones around it.
    pub catches: *mut Active,
    /// The exception it handles: `__current_exception` hands out the addresses of these two fields.
    pub record: *mut Record,
    pub context: *mut u8,
    /// C++ exceptions thrown and not yet caught.
    pub uncaught: u64,
    /// For the handler called next: the record of the catch block that runs on top of its frame, or null.
    pub resumed: *mut Record,
    /// A walk reads the program's stack and tables: a fault now is the walk's own.
    pub walking: u64,
    /// The record of the CPU fault that is dispatched, null for an exception the program raised.
    pub fault: *mut Record,
    /// The stack overflowed and its last pages are open.
    pub overflowed: u64,
}

/// The offset of the state in the thread environment block, whose own address lies at 0x30.
pub const AT: usize = 0xE8;

pub fn state() -> *mut State {
    let block: usize;
    unsafe { asm!("mov {}, gs:[0x30]", out(reg) block, options(nostack, readonly, preserves_flags)) };
    (block + AT) as *mut State
}
