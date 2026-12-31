//! `derpbase.dll`: functions of `kernel32`, `advapi32` and `user32` that DerpOS runs in the program (user mode) instead
//! of in the kernel. Built by the kernel's build.rs for 64 bit programs (the loader points the names in `USER_NAMES`,
//! modulenames.rs, here) and, as far as the parts run there, for 32 bit ones (`derpbase32.dll`, the list `IN_PROGRAM` in `win32/dlls.rs`):
//! the modal loops of user32, dialogs, menus from resources and accelerators, and structured exception handling.
#![no_std]
// the loops of strlen and memset must not become calls of themselves
#![no_builtins]

mod accel;
mod dialog;
mod msgbox;
mod resources;
mod user32;
mod xstate;

#[cfg(target_arch = "x86_64")]
mod cmem;
#[cfg(target_arch = "x86_64")]
mod fibers;
#[cfg(target_arch = "x86")]
mod mem32;
#[cfg(target_arch = "x86_64")]
mod once;
#[cfg(target_arch = "x86_64")]
mod playsound;
#[cfg(target_arch = "x86_64")]
mod seh;
#[cfg(target_arch = "x86")]
mod seh32;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
