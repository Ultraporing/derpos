//! `hello-winstd wsock`: Winsock start-up, byte order and address text, and calls on a socket that does not exist
//! (#34). DerpOS has no network: it makes no socket, and the calls that need one fail the way Windows fails them for
//! a number that was never given out. The output is the same on Windows and on DerpOS.

use std::ffi::{CStr, c_char};

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn WSAStartup(version: u16, data: *mut [u8; 408]) -> i32;
    fn WSACleanup() -> i32;
    fn WSAGetLastError() -> i32;
    fn WSASetLastError(error: i32);
    fn htons(value: u16) -> u16;
    fn ntohs(value: u16) -> u16;
    fn htonl(value: u32) -> u32;
    fn ntohl(value: u32) -> u32;
    fn inet_addr(text: *const c_char) -> u32;
    fn inet_ntoa(address: u32) -> *const c_char;
    fn gethostname(buffer: *mut u8, length: i32) -> i32;
    fn socket(family: i32, kind: i32, protocol: i32) -> usize;
    fn closesocket(socket: usize) -> i32;
    fn send(socket: usize, buffer: *const u8, length: i32, flags: i32) -> i32;
    fn recv(socket: usize, buffer: *mut u8, length: i32, flags: i32) -> i32;
    fn connect(socket: usize, address: *const u8, length: i32) -> i32;
    fn inet_pton(family: i32, text: *const c_char, address: *mut u8) -> i32;
    fn inet_ntop(family: i32, address: *const u8, buffer: *mut u8, length: usize) -> *const c_char;
    fn __WSAFDIsSet(socket: usize, set: *const [usize; 65]) -> i32;
}

/// Addresses as text, both families, and a set of sockets.
unsafe fn address_text() {
    unsafe {
        for (family, text) in [(2, c"10.1.2.3"), (23, c"2001:db8::7"), (2, c"10.1.2"), (23, c"::g")] {
            let (mut address, mut back) = ([0u8; 16], [0u8; 64]);
            let ok = inet_pton(family, text.as_ptr(), address.as_mut_ptr());
            let shown = inet_ntop(family, address.as_ptr(), back.as_mut_ptr(), 64);
            println!("pton {family}: {ok} {}", CStr::from_ptr(shown).to_string_lossy());
        }
        let (address, mut small) = ([1u8, 2, 3, 4], [0u8; 4]);
        println!("ntop short: {}", inet_ntop(2, address.as_ptr(), small.as_mut_ptr(), 4).is_null());
        WSASetLastError(0);
        println!("pton family: {} {}", inet_pton(77, c"1".as_ptr(), small.as_mut_ptr()), WSAGetLastError());
        let mut set = [0usize; 65];
        (set[0], set[1]) = (1, 42);
        println!("in set: {} {}", __WSAFDIsSet(42, &set) != 0, __WSAFDIsSet(7, &set) != 0);
    }
}

pub fn run() {
    unsafe {
        let mut data = [0u8; 408];
        println!("before: {} {}", send(0x1234, data.as_ptr(), 1, 0), WSAGetLastError());
        println!("cleanup before: {} {}", WSACleanup(), WSAGetLastError());
        println!("no version: {}", WSAStartup(0x0000, &mut data));
        println!(
            "start: {} {:#x} {:#x}",
            WSAStartup(0x0202, &mut data),
            data[0] as u16 | (data[1] as u16) << 8,
            data[2] as u16 | (data[3] as u16) << 8
        );
        println!("newer: {} {:#x}", WSAStartup(0x0003, &mut data), data[0] as u16 | (data[1] as u16) << 8);
        println!("older: {} {:#x}", WSAStartup(0x0101, &mut data), data[0] as u16 | (data[1] as u16) << 8);
        println!(
            "order: {:#x} {:#x} {:#x} {:#x}",
            htons(0x1234),
            ntohs(0x1234),
            htonl(0x1234_5678),
            ntohl(0x1234_5678)
        );
        println!(
            "inet_addr: {:#x} {:#x} {:#x} {:#x}",
            inet_addr(c"127.0.0.1".as_ptr()),
            inet_addr(c"255.255.255.255".as_ptr()),
            inet_addr(c"1.2.3.256".as_ptr()),
            inet_addr(c"1.2.3.4.5".as_ptr())
        );
        println!("inet_ntoa: {}", CStr::from_ptr(inet_ntoa(0x0403_0201)).to_string_lossy());
        let mut name = [0u8; 64];
        println!("hostname: {} {}", gethostname(name.as_mut_ptr(), 64), name[0] != 0);
        println!("bad family: {} {}", socket(77, 1, 0) == usize::MAX, WSAGetLastError());
        let mut byte = [0u8; 4];
        WSASetLastError(0);
        println!("send: {} {}", send(0x1234, byte.as_ptr(), 4, 0), WSAGetLastError());
        println!("recv: {} {}", recv(0x1234, byte.as_mut_ptr(), 4, 0), WSAGetLastError());
        println!("connect: {} {}", connect(0x1234, byte.as_ptr(), 4), WSAGetLastError());
        println!("close: {} {}", closesocket(0x1234), WSAGetLastError());
        address_text();
        println!("cleanup: {} {} {} {}", WSACleanup(), WSACleanup(), WSACleanup(), WSACleanup());
    }
    println!("wsock: done");
}
