//! Address hints of `mmap2`: a free address is followed, a taken or impossible one is not.

use super::*;

/// `mmap2` of anonymous private memory with read and write; the address, or minus the error number.
unsafe fn map(at: u32, length: u32, flags: u32) -> i32 {
    unsafe {
        let got = syscall(192, at, length, 3, 0x22 | flags, -1i32, 0);
        if got == -1 { -*__errno_location() } else { got }
    }
}

unsafe fn unmap(at: u32, length: u32) -> bool {
    unsafe { syscall(91, at, length) == 0 }
}

pub(super) unsafe fn run() {
    unsafe {
        const AT: u32 = 0x2345_0000;
        const NOREPLACE: u32 = 0x10_0000;
        let first = map(AT, 8192, 0) as u32;
        (first as usize as *mut u32).write_volatile(5);
        // the same address again is taken, also by its second page: the kernel chooses another, and keeps the first
        let second = map(AT + 4096, 4096, 0) as u32;
        let chosen = second != AT + 4096 && second != 0 && (first as usize as *const u32).read_volatile() == 5;
        let followed = first == AT && chosen && unmap(second, 4096);
        // free again, and a hint inside a page counts as that page
        let again = unmap(first, 8192) && map(AT + 123, 4096, 0) as u32 == AT;
        printf(c"libc: hint %s\n".as_ptr(), word(followed && again));
        let taken = map(AT, 4096, NOREPLACE) == -17 && map(AT + 1, 4096, NOREPLACE) == -22;
        let free = map(AT + 0x1_0000, 4096, NOREPLACE) as u32 == AT + 0x1_0000;
        printf(c"libc: noreplace %s\n".as_ptr(), word(taken && free && unmap(AT, 0x2_0000)));
        // the end of the address space, the stack and the first page are not to be had
        let mut refused = true;
        for bad in [0xFFFF_F000u32, 0xBFFF_F000, 0x1000] {
            let got = map(bad, 4096, 0) as u32;
            refused &= got != bad && got >= 0x1_0000 && unmap(got, 4096);
        }
        printf(c"libc: bad hints %s\n".as_ptr(), word(refused));
    }
}
