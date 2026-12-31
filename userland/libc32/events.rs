//! epoll, eventfd, signalfd and timerfd as a 32 bit C library uses them.

use super::*;

const EPOLL_CTL_ADD: c_int = 1;
const EPOLLIN: u32 = 1;
const NONBLOCK: c_int = 0o4000;
const CLOCK_MONOTONIC: c_int = 1;
const SIG_BLOCK: c_int = 0;
const SIGUSR1: c_int = 10;
const EFAULT: c_int = 14;

/// `struct epoll_event` of i386: 12 bytes.
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Event {
    events: u32,
    data: u64,
}

/// musl's `sigset_t`.
#[repr(C)]
pub(super) struct Signals(pub(super) [u32; 32]);

unsafe extern "C" {
    fn epoll_create1(flags: c_int) -> c_int;
    fn epoll_ctl(epoll: c_int, operation: c_int, descriptor: c_int, event: *mut Event) -> c_int;
    fn epoll_wait(epoll: c_int, events: *mut Event, max: c_int, timeout: c_int) -> c_int;
    fn epoll_pwait(epoll: c_int, events: *mut Event, max: c_int, timeout: c_int, mask: *const Signals) -> c_int;
    fn eventfd(initial: u32, flags: c_int) -> c_int;
    fn signalfd(descriptor: c_int, mask: *const Signals, flags: c_int) -> c_int;
    fn timerfd_create(clock: c_int, flags: c_int) -> c_int;
    // musl with 64 bit times: the plain names are its old 32 bit entry points
    #[link_name = "__timerfd_settime64"]
    fn timerfd_settime(descriptor: c_int, flags: c_int, new: *const [i64; 4], old: *mut [i64; 4]) -> c_int;
    #[link_name = "__timerfd_gettime64"]
    fn timerfd_gettime(descriptor: c_int, current: *mut [i64; 4]) -> c_int;
    fn sigprocmask(how: c_int, new: *const Signals, old: *mut Signals) -> c_int;
    fn write(descriptor: c_int, buffer: *const u8, count: usize) -> isize;
}

/// Waits and answers the data of the one event that is ready (0: none, or more than one).
unsafe fn one(epoll: c_int, timeout: c_int) -> u64 {
    let mut ready = [Event { events: 0, data: 0 }; 4];
    let found = unsafe { epoll_wait(epoll, ready.as_mut_ptr(), 4, timeout) };
    if found == 1 { ready[0].data } else { 0 }
}

unsafe fn watch(epoll: c_int, descriptor: c_int, data: u64) -> bool {
    let mut event = Event { events: EPOLLIN, data };
    unsafe { epoll_ctl(epoll, EPOLL_CTL_ADD, descriptor, &mut event) == 0 }
}

pub fn run() {
    unsafe {
        let mut mask = Signals([0; 32]);
        mask.0[0] = 1 << (SIGUSR1 - 1);
        sigprocmask(SIG_BLOCK, &mask, core::ptr::null_mut());
        let epoll = epoll_create1(0);
        let counter = eventfd(0, NONBLOCK);
        let signals = signalfd(-1, &mask, NONBLOCK);
        let timer = timerfd_create(CLOCK_MONOTONIC, 0);
        let added = watch(epoll, counter, 0x1122_3344_5566_7788) && watch(epoll, signals, 2) && watch(epoll, timer, 3);
        let nothing = one(epoll, 0) == 0;
        let five = 5u64.to_ne_bytes();
        let mut back = [0u8; 8];
        let counted = write(counter, five.as_ptr(), 8) == 8
            && one(epoll, -1) == 0x1122_3344_5566_7788
            && read(counter, back.as_mut_ptr(), 8) == 8
            && back == five;
        let refused = refused(epoll_wait(epoll, 16 as *mut Event, 4, 0), EFAULT);
        if added && nothing && counted && refused {
            printf(c"libc: epoll eventfd ok\n".as_ptr());
        }
        raise(SIGUSR1);
        let mut record = [0u8; 128];
        if one(epoll, 1000) == 2 && read(signals, record.as_mut_ptr(), 128) == 128 && record[0] == SIGUSR1 as u8 {
            printf(c"libc: signalfd ok\n".as_ptr());
        }
        // 20 ms, once
        let time = [0i64, 0, 0, 20_000_000];
        let mut old = [-1i64; 4];
        let mut left = [-1i64; 4];
        let armed = timerfd_settime(timer, 0, &time, &mut old) == 0 && timerfd_gettime(timer, &mut left) == 0;
        let mut ready = [Event { events: 0, data: 0 }; 4];
        let empty = Signals([0; 32]);
        let fired = epoll_pwait(epoll, ready.as_mut_ptr(), 4, 2000, &empty) == 1 && { ready[0].data } == 3;
        // nanoseconds: musl fills only the lower half
        let unarmed = old[0] == 0 && old[2] == 0 && old[1] as u32 == 0 && old[3] as u32 == 0;
        if armed && unarmed && left[0] == 0 && left[2] == 0 && fired {
            printf(c"libc: timerfd ok\n".as_ptr());
        }
    }
}
