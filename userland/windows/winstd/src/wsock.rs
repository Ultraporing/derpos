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
        println!("cleanup: {} {} {} {}", WSACleanup(), WSACleanup(), WSACleanup(), WSACleanup());
    }
    println!("wsock: done");
}
