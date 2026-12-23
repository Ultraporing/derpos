//! The socket calls of 32 bit programs over loopback: through the C library (`socketcall`), by their own numbers, and
//! `sendmsg`/`recvmsg` with the 32 bit message header.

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

pub(super) unsafe fn run() {
    unsafe {
        printf(c"libc: tcp %s\n".as_ptr(), word(stream()));
        printf(c"libc: udp %s\n".as_ptr(), word(datagrams()));
        // the calls by their own numbers: socket, bind to an address that is not there, and pointers that are wrong
        let fd = syscall(359, 2, 1, 0);
        let bad = refused(syscall(361, fd, 0xFFFF_FFF0u32, 16), 14) && refused(syscall(102, 3, 0xFFFF_FFF0u32), 14);
        let unknown = refused(syscall(102, 99, 0), 22);
        let good = syscall(361, fd, loopback([0; 2]).as_ptr(), 16) == 0 && syscall(363, fd, 1) == 0;
        close(fd);
        printf(c"libc: direct %s\n".as_ptr(), word(fd >= 0 && bad && unknown && good));
    }
}
