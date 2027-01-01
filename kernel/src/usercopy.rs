//! The one door through which the kernel reads and writes a program's memory by the program's own addresses.
//!
//! With SMAP (switched on where the CPU has it) a supervisor access to a user page faults unless EFLAGS.AC is set.
//! Only this file sets it (`stac`), for one copy or one atomic instruction, and no code of the kernel runs in between:
//! a dereference of a program's address anywhere else halts the machine instead of going unnoticed. Every kernel
//! entry clears AC (`syscall` through its flag mask, interrupts and exceptions with `shut`), so a program cannot open
//! the door for the kernel; a thread preempted inside gets its flags back with its frame.
//!
//! The callers check that the program has the pages (`Process::accessible`). Here only the range is held against the
//! addresses programs can have at all, so that no mistake in a caller can turn into an access to kernel memory.
//! (Memory reached through the physical map, as `Process::translate` gives it, is not a program's address.)

use crate::cpu::features;
use crate::process::reach;
use alloc::vec::Vec;
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

static SMAP: AtomicBool = AtomicBool::new(false);

/// CR4.SMAP is about to be set on this CPU: from now on the door is opened and closed. Never without the feature
/// (`stac` is an invalid instruction there).
pub fn use_smap() {
    SMAP.store(true, Ordering::Relaxed);
}

/// Whether accesses are guarded by SMAP.
pub fn smap() -> bool {
    SMAP.load(Ordering::Relaxed)
}

/// Opens the door and gives back the program's PKRU, which also counts for the kernel's accesses to its pages: a
/// program that denies itself a key must not make the kernel fault. It is part of the thread's state, so a switch
/// inside keeps the zero.
#[inline(always)]
#[must_use]
fn open() -> u32 {
    let keys = if features::protection_keys() { features::rdpkru() } else { 0 };
    if keys != 0 {
        features::wrpkru(0);
    }
    if smap() {
        // SAFETY: the CPU has SMAP; `stac` changes EFLAGS.AC only
        unsafe { asm!("stac", options(nostack)) }
    }
    keys
}

#[inline(always)]
fn close(keys: u32) {
    shut();
    if keys != 0 {
        features::wrpkru(keys);
    }
}

/// Clears EFLAGS.AC: after an access, and first thing in every interrupt and exception (the CPU keeps the flag of
/// what it interrupted, which a program chooses).
#[inline(always)]
pub fn shut() {
    if smap() {
        // SAFETY: as `stac`
        unsafe { asm!("clac", options(nostack)) }
    }
}

/// A range outside what programs can have is a missing check in the kernel: stop rather than touch it.
fn check(address: u64, length: usize) {
    assert!(crate::process::user_range(address, length as u64), "not a program's memory: {address:#x}+{length:#x}");
}

/// Values that any bytes form: integers, arrays of them and structs of them.
///
/// # Safety
/// Every bit pattern of the type's size must be a valid value.
pub unsafe trait Plain: Copy {}

// SAFETY: integers have no invalid patterns
unsafe impl Plain for u8 {}
// SAFETY: as above
unsafe impl Plain for u16 {}
// SAFETY: as above
unsafe impl Plain for i16 {}
// SAFETY: as above
unsafe impl Plain for u32 {}
// SAFETY: as above
unsafe impl Plain for i32 {}
// SAFETY: as above
unsafe impl Plain for u64 {}
// SAFETY: as above
unsafe impl Plain for i64 {}
// SAFETY: an array of such values is one
unsafe impl<T: Plain, const N: usize> Plain for [T; N] {}

/// The one place bytes cross. One side is the program's (checked by the caller of this), one the kernel's.
///
/// # Safety
/// `length` bytes are readable at `from` and writable at `to`, and the two do not overlap.
#[inline(always)]
unsafe fn cross(from: *const u8, to: *mut u8, length: usize) {
    // a value of a register's width is moved in one piece: a thread of the program never sees half of it
    macro_rules! one {
        ($register:tt, $class:ident) => {{
            let keys = open();
            // SAFETY: the caller's promise, for exactly the width of the register
            unsafe {
                asm!(
                    concat!("mov {value", $register, "}, [{from}]"),
                    concat!("mov [{to}], {value", $register, "}"),
                    from = in(reg) from, to = in(reg) to, value = out($class) _,
                    options(nostack, preserves_flags),
                );
            }
            close(keys);
        }};
    }
    match length {
        1 => one!("", reg_byte),
        2 => one!(":x", reg),
        4 => one!(":e", reg),
        8 => one!(":r", reg),
        _ => {
            let keys = open();
            // SAFETY: the caller's promise; DF is clear in the kernel
            unsafe {
                asm!("rep movsb", inout("rsi") from => _, inout("rdi") to => _, inout("rcx") length => _,
                    options(nostack, preserves_flags));
            }
            close(keys);
        }
    }
}

core::arch::global_asm!(
    ".global usercopy_probe",
    "usercopy_probe:", // rdi from, rsi to; eax 0, or 1 if the load faulted
    ".global usercopy_probe_load",
    "usercopy_probe_load:",
    "mov rax, [rdi]",
    "mov [rsi], rax",
    "xor eax, eax",
    "ret",
    ".global usercopy_probe_failed",
    "usercopy_probe_failed:",
    "mov eax, 1",
    "ret",
);

unsafe extern "sysv64" {
    fn usercopy_probe(from: u64, to: *mut u64) -> u32;
    static usercopy_probe_load: u8;
    static usercopy_probe_failed: u8;
}

/// Where the kernel goes on after a page fault at `rip`, if that was the load of `try_read`.
pub fn fixup(rip: u64) -> Option<u64> {
    // only the addresses of the two labels are taken
    let (load, failed) = (&raw const usercopy_probe_load, &raw const usercopy_probe_failed);
    (rip == load as u64).then_some(failed as u64)
}

/// A word of the program's memory that may go away while it is read (another CPU unmaps it, and the caller, in an
/// interrupt, cannot wait for that): None if it is not there.
pub fn try_read(address: u64) -> Option<u64> {
    if !crate::process::user_range(address, 8) {
        return None;
    }
    let mut value = 0;
    let keys = open();
    // SAFETY: a range of a program; a fault of the load is caught (`fixup`)
    let failed = unsafe { usercopy_probe(address, &mut value) };
    close(keys);
    (failed == 0).then_some(value)
}

/// Fills `out` with the program's memory at `address`.
pub fn read_slice<T: Plain>(address: u64, out: &mut [T]) {
    let length = size_of_val(out);
    if length == 0 {
        return;
    }
    check(address, length);
    let out = out.as_mut_ptr().cast::<u8>();
    // SAFETY: a range of the program that the caller checked; `out` is kernel memory of that length, plain values
    reach(address, length, false, true, |from, at, n| unsafe { cross(from, out.add(at), n) });
}

/// Writes `data` to the program's memory at `address`.
pub fn write_slice<T: Plain>(address: u64, data: &[T]) {
    let length = size_of_val(data);
    if length == 0 {
        return;
    }
    check(address, length);
    let data = data.as_ptr().cast::<u8>();
    // SAFETY: a range of the program that the caller checked; `data` is kernel memory of that length
    reach(address, length, true, true, |to, at, n| unsafe { cross(data.add(at), to, n) });
}

pub fn read<T: Plain>(address: u64) -> T {
    // zeroed: what a driver no longer gives is left out
    let mut value = core::mem::MaybeUninit::<T>::zeroed();
    check(address, size_of::<T>());
    let out = value.as_mut_ptr().cast::<u8>();
    // SAFETY: a checked range of the program; the value has its size, and any bytes are a `T`
    unsafe {
        reach(address, size_of::<T>(), false, true, |from, at, n| cross(from, out.add(at), n));
        value.assume_init()
    }
}

pub fn write<T: Plain>(address: u64, value: T) {
    write_slice(address, &[value]);
}

/// A copy of `length` values of the program's memory.
pub fn vec<T: Plain + Default>(address: u64, length: usize) -> Vec<T> {
    let mut out = alloc::vec![T::default(); length];
    read_slice(address, &mut out);
    out
}

/// Sets `length` bytes of the program's memory to `byte`.
pub fn fill(address: u64, byte: u8, length: usize) {
    if length == 0 {
        return;
    }
    check(address, length);
    reach(address, length, true, true, |to, _, n| {
        let keys = open();
        // SAFETY: a range of the program that the caller checked; DF is clear in the kernel
        unsafe {
            asm!("rep stosb", inout("rdi") to => _, inout("rcx") n => _, in("al") byte,
                options(nostack, preserves_flags));
        }
        close(keys);
    });
}

/// From one place of the program's memory to another. The ranges do not overlap.
pub fn copy(from: u64, to: u64, length: usize) {
    if length == 0 {
        return;
    }
    check(from, length);
    check(to, length);
    // through the kernel, as either side may be a driver's page that `reach` handles one at a time
    let mut part = [0u8; 256];
    let mut done = 0;
    while done < length {
        let n = (length - done).min(part.len());
        read_slice(from + done as u64, &mut part[..n]);
        write_slice(to + done as u64, &part[..n]);
        done += n;
    }
}

/// `memcmp` of two ranges of the program: the difference of the first bytes that differ, else 0.
pub fn compare(first: u64, second: u64, length: usize) -> i32 {
    let (mut a, mut b) = ([0u8; 256], [0u8; 256]);
    let mut done = 0;
    while done < length {
        let n = (length - done).min(a.len());
        read_slice(first + done as u64, &mut a[..n]);
        read_slice(second + done as u64, &mut b[..n]);
        if let Some((x, y)) = a[..n].iter().zip(&b[..n]).find(|(x, y)| x != y) {
            return *x as i32 - *y as i32;
        }
        done += n;
    }
    0
}

/// An atomic word in the program's memory, which its threads change too. Every method is one instruction with the
/// door open.
macro_rules! user_atomic {
    ($name:ident, $atomic:ty, $int:ty) => {
        #[derive(Clone, Copy)]
        pub struct $name(u64);

        impl $name {
            /// The word at `address`, which the caller checked (aligned, writable).
            pub fn at(address: u64) -> Self {
                check(address, size_of::<$int>());
                Self(address)
            }

            /// `operation` is one atomic instruction: it is private so that nothing else runs with the door open.
            /// A word a driver no longer gives reads as 0 and keeps nothing.
            #[inline(always)]
            fn run<R>(self, write: bool, operation: impl FnOnce(&$atomic) -> R) -> R {
                let (mut operation, mut result) = (Some(operation), None);
                reach(self.0, size_of::<$int>(), write, true, |word, _, _| {
                    let Some(operation) = operation.take() else { return };
                    let keys = open();
                    // SAFETY: a checked word of the program, shared with its threads only atomically
                    result = Some(operation(unsafe { &*(word as *const $atomic) }));
                    close(keys);
                });
                match (result, operation) {
                    (Some(result), _) => result,
                    (None, Some(operation)) => operation(&<$atomic>::new(0)),
                    (None, None) => unreachable!(),
                }
            }

            /// `load` without asking a driver, as under a spin lock: None if the word is not there just now.
            pub fn try_load(self, order: Ordering) -> Option<$int> {
                let mut value = None;
                reach(self.0, size_of::<$int>(), false, false, |word, _, _| {
                    let keys = open();
                    // SAFETY: as `run`
                    value = Some(unsafe { &*(word as *const $atomic) }.load(order));
                    close(keys);
                });
                value
            }

            pub fn load(self, order: Ordering) -> $int {
                self.run(false, |word| word.load(order))
            }

            pub fn store(self, value: $int, order: Ordering) {
                self.run(true, |word| word.store(value, order))
            }

            pub fn swap(self, value: $int, order: Ordering) -> $int {
                self.run(true, |word| word.swap(value, order))
            }

            pub fn fetch_add(self, value: $int, order: Ordering) -> $int {
                self.run(true, |word| word.fetch_add(value, order))
            }

            pub fn fetch_sub(self, value: $int, order: Ordering) -> $int {
                self.run(true, |word| word.fetch_sub(value, order))
            }

            pub fn compare_exchange(
                self,
                current: $int,
                new: $int,
                success: Ordering,
                failure: Ordering,
            ) -> Result<$int, $int> {
                self.run(true, |word| word.compare_exchange(current, new, success, failure))
            }

            /// `change` runs with the door closed.
            pub fn try_update(
                self,
                set: Ordering,
                fetch: Ordering,
                mut change: impl FnMut($int) -> Option<$int>,
            ) -> Result<$int, $int> {
                let mut seen = self.load(fetch);
                while let Some(new) = change(seen) {
                    match self.compare_exchange(seen, new, set, fetch) {
                        Ok(old) => return Ok(old),
                        Err(now) => seen = now,
                    }
                }
                Err(seen)
            }
        }
    };
}

user_atomic!(UserU32, AtomicU32, u32);
user_atomic!(UserU64, AtomicU64, u64);
