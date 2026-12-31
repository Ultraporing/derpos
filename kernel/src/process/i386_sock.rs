//! The socket calls of 32 bit programs: by their own numbers or through `socketcall`, which takes the arguments as an
//! array in memory. Addresses and options look the same as for 64 bit programs; pointers are moved to where the kernel
//! sees them, and the differing message headers are read by sock/msg.rs.

use super::*;

const SOCKETCALL: u32 = 102;

/// (i386 number, `socketcall` number, the 64 bit one, arguments, which of them are pointers: bit n for argument n).
/// `send` and `recv` are `sendto` and `recvfrom` without an address.
const CALLS: &[(u32, u64, u64, usize, u8)] = &[
    (359, 1, 41, 3, 0),         // socket
    (361, 2, 49, 3, 2),         // bind
    (362, 3, 42, 3, 2),         // connect
    (363, 4, 50, 2, 0),         // listen
    (0, 5, 43, 3, 0b110),       // accept
    (367, 6, 51, 3, 0b110),     // getsockname
    (368, 7, 52, 3, 0b110),     // getpeername
    (360, 8, 53, 4, 0b1000),    // socketpair
    (0, 9, 44, 4, 2),           // send
    (0, 10, 45, 4, 2),          // recv
    (369, 11, 44, 6, 0b10010),  // sendto
    (371, 12, 45, 6, 0b110010), // recvfrom
    (373, 13, 48, 2, 0),        // shutdown
    (366, 14, 54, 5, 0b1000),   // setsockopt
    (365, 15, 55, 5, 0b11000),  // getsockopt
    (370, 16, 46, 3, 2),        // sendmsg
    (372, 17, 47, 3, 2),        // recvmsg
    (364, 18, 288, 4, 0b110),   // accept4
    (337, 19, 299, 4, 2),       // recvmmsg (the time limit is not used)
    (345, 20, 307, 4, 2),       // sendmmsg
    (417, 0, 299, 4, 2),        // recvmmsg_time64
];

/// Is the i386 `number` a socket call?
pub(super) fn covers(number: u32) -> bool {
    number == SOCKETCALL || CALLS.iter().any(|c| c.0 != 0 && c.0 == number)
}

/// As `i386_calls::translated`: `a` as the program gave it; interrupts are off on entry and on return.
pub(super) fn translated(number: u32, a: [u64; 6]) -> Option<i64> {
    let process = current()?;
    cpu::sti();
    // SAFETY: the process outlives the call (`run` waits for its threads), as in `syscall`
    let own: &Own = unsafe { &*Arc::as_ptr(&process.own) };
    own.lock();
    let result = process.socket32(number, a);
    process.reap_sockets();
    own.unlock();
    cpu::cli();
    Some(result)
}

/// Does the socket call `number` (arguments as the program gave them) start again after a handler with `SA_RESTART`?
/// accept, recv, recvfrom and recvmsg do, unless the socket has a receive timeout.
pub(super) fn restarts(number: u32, a: [u64; 6]) -> bool {
    let Some(process) = current() else { return false };
    cpu::sti();
    // SAFETY: the process outlives the call (`run` waits for its threads), as in `syscall`
    let own: &Own = unsafe { &*Arc::as_ptr(&process.own) };
    own.lock();
    let call = if number == SOCKETCALL {
        CALLS.iter().find(|c| c.1 != 0 && c.1 == a[0])
    } else {
        CALLS.iter().find(|c| c.0 != 0 && c.0 == number)
    };
    let descriptor = match number {
        SOCKETCALL => process.take::<4>(BASE + a[1]).map(|w| u32::from_le_bytes(w) as u64),
        _ => Some(a[0]),
    };
    let restart = match (call, descriptor) {
        (Some(&(_, _, native @ (43 | 45 | 47 | 288), ..)), Some(fd)) => !process.has_receive_timeout(native, fd),
        _ => false,
    };
    own.unlock();
    cpu::cli();
    restart
}

impl Process {
    fn socket32(&mut self, number: u32, mut a: [u64; 6]) -> i64 {
        let call = if number == SOCKETCALL {
            let which = a[0];
            let Some(call) = CALLS.iter().find(|c| c.1 != 0 && c.1 == which) else { return EINVAL };
            let (array, count) = (BASE + a[1], call.3);
            if !self.accessible(array, count as u64 * 4, false) {
                return EFAULT;
            }
            a = [0; 6];
            for (i, value) in a.iter_mut().enumerate().take(count) {
                let Some(word) = self.take::<4>(array + i as u64 * 4) else { return EFAULT };
                *value = u32::from_le_bytes(word) as u64;
            }
            call
        } else {
            let Some(call) = CALLS.iter().find(|c| c.0 != 0 && c.0 == number) else { return ENOSYS };
            call
        };
        let &(_, _, native, count, pointers) = call;
        for (i, value) in a.iter_mut().enumerate() {
            if i >= count {
                *value = 0;
            } else if pointers >> i & 1 != 0 && *value != 0 {
                *value += BASE; // null stays null
            }
        }
        self.socket_call(native, a)
    }
}
