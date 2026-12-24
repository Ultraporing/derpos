//! The socket calls of 32 bit programs over loopback: through the C library (`socketcall`), by their own numbers, and
//! `sendmsg`/`recvmsg` with the 32 bit message header and control data (a passed descriptor).

use super::*;

#[link(name = "c", kind = "static")]
unsafe extern "C" {
    fn socket(domain: c_int, kind: c_int, protocol: c_int) -> c_int;
    fn bind(fd: c_int, address: *const u8, length: u32) -> c_int;
    fn listen(fd: c_int, backlog: c_int) -> c_int;
    fn connect(fd: c_int, address: *const u8, length: u32) -> c_int;
    fn accept(fd: c_int, address: *mut u8, length: *mut u32) -> c_int;
    fn getsockname(fd: c_int, address: *mut u8, length: *mut u32) -> c_int;
    fn send(fd: c_int, data: *const u8, length: usize, flags: c_int) -> isize;
    fn recv(fd: c_int, data: *mut u8, length: usize, flags: c_int) -> isize;
    fn sendmsg(fd: c_int, message: *const Message, flags: c_int) -> isize;
    fn recvmsg(fd: c_int, message: *mut Message, flags: c_int) -> isize;
    fn socketpair(domain: c_int, kind: c_int, protocol: c_int, fds: *mut c_int) -> c_int;
    fn setsockopt(fd: c_int, level: c_int, option: c_int, value: *const u8, length: u32) -> c_int;
}

#[repr(C)]
struct Message {
    name: *mut u8,
    name_length: u32,
    vectors: *mut [usize; 2],
    vector_count: usize,
    control: usize,
    control_length: usize,
    flags: u32,
}

/// `struct sockaddr_in` of 127.0.0.1.
fn loopback(port: [u8; 2]) -> [u8; 16] {
    let mut address = [0u8; 16];
    address[0] = 2;
    address[2..4].copy_from_slice(&port);
    address[4..8].copy_from_slice(&[127, 0, 0, 1]);
    address
}

/// A socket bound to a free port of 127.0.0.1, and its address.
unsafe fn bound(kind: c_int) -> (c_int, [u8; 16]) {
    unsafe {
        let fd = socket(2, kind, 0);
        let mut address = loopback([0; 2]);
        let mut length = 16u32;
        if bind(fd, address.as_ptr(), 16) != 0 || getsockname(fd, address.as_mut_ptr(), &mut length) != 0 {
            return (-1, address);
        }
        (fd, address)
    }
}

unsafe fn stream() -> bool {
    unsafe {
        let (server, address) = bound(1);
        if server < 0 || listen(server, 4) != 0 {
            return false;
        }
        let client = socket(2, 1, 0);
        let connected = connect(client, address.as_ptr(), 16) == 0;
        let (mut peer, mut length) = ([0u8; 16], 16u32);
        let taken = accept(server, peer.as_mut_ptr(), &mut length);
        let mut got = [0u8; 8];
        let moved = send(client, b"32bit".as_ptr(), 5, 0) == 5 && recv(taken, got.as_mut_ptr(), 8, 0) == 5;
        let right = connected && taken >= 0 && length == 16 && peer[4] == 127 && moved && &got[..5] == b"32bit";
        for fd in [server, client, taken] {
            close(fd);
        }
        right
    }
}

unsafe fn datagrams() -> bool {
    unsafe {
        let (one, to) = bound(2);
        let (two, from) = bound(2);
        let wait = [5u32, 0];
        // SOL_SOCKET, SO_RCVTIMEO with the old 32 bit times
        setsockopt(one, 1, 20, wait.as_ptr().cast(), 8);
        let mut first = *b"mess";
        let mut second = *b"age";
        let mut vectors = [[first.as_mut_ptr() as usize, 4], [second.as_mut_ptr() as usize, 3]];
        let mut address = to;
        let out = Message {
            name: address.as_mut_ptr(),
            name_length: 16,
            vectors: vectors.as_mut_ptr(),
            vector_count: 2,
            control: 0,
            control_length: 0,
            flags: 0,
        };
        let sent = sendmsg(two, &out, 0) == 7;
        let mut got = [0u8; 8];
        let mut room = [[got.as_mut_ptr() as usize, 5]];
        let mut name = [0u8; 16];
        let mut back = Message {
            name: name.as_mut_ptr(),
            name_length: 16,
            vectors: room.as_mut_ptr(),
            vector_count: 1,
            control: 0,
            control_length: 0,
            flags: 0,
        };
        let n = recvmsg(one, &mut back, 0);
        // cut to the room, and the message says so (MSG_TRUNC)
        let right = sent && n == 5 && &got[..5] == b"messa" && back.flags == 0x20 && name == from;
        close(one);
        close(two);
        right
    }
}

/// An open file goes over a Unix socket pair; `struct cmsghdr` of i386 is three 32 bit words.
unsafe fn passing() -> bool {
    unsafe {
        let mut pair = [0 as c_int; 2];
        let file = open(c"x86.elf".as_ptr(), 0);
        if file < 0 || socketpair(1, 1, 0, pair.as_mut_ptr()) != 0 {
            return false;
        }
        let mut byte = *b"x";
        let mut vectors = [[byte.as_mut_ptr() as usize, 1]];
        let mut control = [16u32, 1, 1, file as u32]; // length, SOL_SOCKET, SCM_RIGHTS, the descriptor
        let mut message = Message {
            name: core::ptr::null_mut(),
            name_length: 0,
            vectors: vectors.as_mut_ptr(),
            vector_count: 1,
            control: control.as_mut_ptr() as usize,
            control_length: 16,
            flags: 0,
        };
        let sent = sendmsg(pair[0], &message, 0) == 1;
        control = [0; 4];
        let got = recvmsg(pair[1], &mut message, 0) == 1;
        let [length, level, kind, passed] = control;
        let header = (length, level, kind) == (16, 1, 1) && message.control_length == 16 && message.flags == 0;
        let mut magic = [0u8; 4];
        let same = passed as c_int != file && read(passed as c_int, magic.as_mut_ptr(), 4) == 4;
        // control data that is not the program's memory
        message.control = 0xFFFF_FFF0;
        let refused = sendmsg(pair[0], &message, 0) == -1 && *__errno_location() == 14;
        for fd in [file, passed as c_int, pair[0], pair[1]] {
            close(fd);
        }
        sent && got && header && same && &magic == b"\x7fELF" && refused
    }
}

pub(super) unsafe fn run() {
    unsafe {
        printf(c"libc: tcp %s\n".as_ptr(), word(stream()));
        printf(c"libc: udp %s\n".as_ptr(), word(datagrams()));
        printf(c"libc: rights %s\n".as_ptr(), word(passing()));
        // the calls by their own numbers: socket, bind to an address that is not there, and pointers that are wrong
        let fd = syscall(359, 2, 1, 0);
        let bad = refused(syscall(361, fd, 0xFFFF_FFF0u32, 16), 14) && refused(syscall(102, 3, 0xFFFF_FFF0u32), 14);
        let unknown = refused(syscall(102, 99, 0), 22);
        let good = syscall(361, fd, loopback([0; 2]).as_ptr(), 16) == 0 && syscall(363, fd, 1) == 0;
        close(fd);
        printf(c"libc: direct %s\n".as_ptr(), word(fd >= 0 && bad && unknown && good));
    }
}
