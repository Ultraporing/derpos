//! The system calls (x86-64 `syscall`, the numbers of DerpOS's system call core). Programs rarely need this.

use core::arch::asm;

pub mod number {
    pub const READ: u64 = 0;
    pub const WRITE: u64 = 1;
    pub const OPEN: u64 = 2;
    pub const CLOSE: u64 = 3;
    pub const LSEEK: u64 = 8;
    pub const MMAP: u64 = 9;
    pub const MUNMAP: u64 = 11;
    pub const NANOSLEEP: u64 = 35;
    pub const SOCKET: u64 = 41;
    pub const CONNECT: u64 = 42;
    pub const ACCEPT: u64 = 43;
    pub const BIND: u64 = 49;
    pub const LISTEN: u64 = 50;
    pub const CLONE: u64 = 56;
    pub const EXIT: u64 = 60;
    pub const RENAME: u64 = 82;
    pub const MKDIR: u64 = 83;
    pub const UNLINK: u64 = 87;
    pub const FUTEX: u64 = 202;
    pub const CLOCK_GETTIME: u64 = 228;
    pub const EXIT_GROUP: u64 = 231;
    /// DerpOS only: a test result for `testreport`.
    pub const DERP_REPORT: u64 = 0x4452_0001;
}

/// A failed call: the error number, as on Linux (2: not found, 30: read-only volume, ...).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error(pub i32);

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let text = match self.0 {
            2 => "not found",
            5 => "input/output error",
            9 => "bad file descriptor",
            12 => "out of memory",
            13 => "access denied",
            17 => "already exists",
            22 => "invalid argument",
            28 => "no space left",
            30 => "the volume is read-only",
            38 => "not supported",
            111 => "connection refused",
            _ => "error",
        };
        write!(f, "{text} ({})", self.0)
    }
}

pub type Result<T> = core::result::Result<T, Error>;

/// One system call. The kernel checks every pointer it is given.
pub fn call(number: u64, [a, b, c, d, e, f]: [u64; 6]) -> i64 {
    let result;
    // SAFETY: `syscall` changes only rax, rcx and r11; what the kernel writes through pointers is the caller's
    // business (no `nomem`).
    unsafe {
        asm!("syscall", inlateout("rax") number => result, in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d,
             in("r8") e, in("r9") f, out("rcx") _, out("r11") _, options(nostack));
    }
    result
}

/// `call`, with the kernel's negative error numbers as `Err`.
pub fn check(number: u64, arguments: [u64; 6]) -> Result<u64> {
    let result = call(number, arguments);
    if (-4095..0).contains(&result) { Err(Error(-result as i32)) } else { Ok(result as u64) }
}

/// Called by the entry point that `main!` makes.
#[doc(hidden)]
pub extern "C" fn start(stack: *mut u64) -> ! {
    unsafe extern "C" {
        fn derpos_main() -> i32;
    }
    crate::start::remember(stack);
    // SAFETY: `main!` defines it with this signature.
    let code = unsafe { derpos_main() };
    crate::exit(code)
}
