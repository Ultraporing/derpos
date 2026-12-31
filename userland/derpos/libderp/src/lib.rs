//! libderp: native DerpOS programs (docs/sdk.md). No standard library; `alloc` (`Vec`, `String`, `format!`) works.
//!
//! ```ignore
//! #![no_std]
//! #![no_main]
//! derpos::main!(main);
//! fn main() -> i32 {
//!     derpos::println!("hello");
//!     0
//! }
//! ```

#![no_std]

pub extern crate alloc;

pub mod fs;
mod heap;
pub mod io;
pub mod net;
pub mod sync;
pub mod sys;
pub mod test;
pub mod thread;
pub mod time;

/// The version of the native ABI this library is built for; DerpOS refuses programs with a newer one.
pub const ABI: u32 = 1;

pub use start::{Args, args, exit};
mod start;

/// The DerpOS mark: an ELF note that `main!` places in the program.
#[doc(hidden)]
#[repr(C, align(4))]
pub struct Note {
    name_size: u32,
    value_size: u32,
    kind: u32,
    name: [u8; 8],
    abi: u32,
}

impl Note {
    #[doc(hidden)]
    pub const MARK: Note = Note { name_size: 7, value_size: 4, kind: 1, name: *b"DerpOS\0\0", abi: ABI };
}

/// Makes `fn main() -> i32` the program: marks it as a DerpOS program and adds its entry point.
#[macro_export]
macro_rules! main {
    ($main:path) => {
        #[used]
        #[unsafe(link_section = ".note.derpos")]
        static DERPOS_NOTE: $crate::Note = $crate::Note::MARK;

        #[unsafe(no_mangle)]
        extern "C" fn derpos_main() -> i32 {
            $main()
        }

        #[unsafe(no_mangle)]
        #[unsafe(naked)]
        extern "C" fn _start() -> ! {
            // the kernel puts argc and argv at the stack pointer
            core::arch::naked_asm!("mov rdi, rsp", "and rsp, -16", "call {start}", "ud2", start = sym $crate::sys::start)
        }
    };
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    eprintln!("{info}");
    exit(101)
}
