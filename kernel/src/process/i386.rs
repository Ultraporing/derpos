//! The system calls of 32 bit programs (`int 0x80`, i386 numbers): each is rewritten to the 64 bit one, a
//! pointer to where the kernel sees it, and handled by `syscall`.

use super::*;

/// Handles `int 0x80` from a 32 bit program. True if the thread has ended. Interrupts are off.
pub fn syscall32(frame: &mut Frame) -> bool {
    let saved = frame.saved;
    // eax; arguments ebx, ecx, edx. The upper halves of the registers mean nothing.
    let [number, a, b, c] = [saved[14], saved[13], saved[12], saved[11]].map(|r| r as u32 as u64);
    let buffer = BASE + b;
    let (number, a, b) = match number {
        1 => (60, a, 0),    // exit
        252 => (231, a, 0), // exit_group
        3 => (0, a, buffer),
        4 => (1, a, buffer),
        20 => (39, 0, 0), // getpid
        _ => {
            frame.saved[14] = ENOSYS as u32 as u64;
            return killed(frame);
        }
    };
    (frame.saved[14], frame.saved[9], frame.saved[10], frame.saved[11]) = (number, a, b, c);
    let ended = syscall(frame);
    if !ended {
        let result = frame.saved[14] as u32 as u64;
        frame.saved = saved;
        frame.saved[14] = result;
    }
    ended
}
