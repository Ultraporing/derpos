//! What the tests of the asynchronous sockets (netasync.rs, netoverlapped.rs) call, and their helpers.

use std::ffi::{c_char, c_void};
use std::ptr::null_mut;

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Overlapped {
    pub(crate) internal: usize,
    pub(crate) high: usize,
    pub(crate) offset: u64,
    pub(crate) event: usize,
}

#[repr(C)]
pub(crate) struct Buffer {
    pub(crate) length: u32,
    pub(crate) at: *mut u8,
}

#[repr(C)]
pub(crate) struct FdSet {
    pub(crate) count: u32,
    pub(crate) sockets: [usize; 64],
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct Message {
    pub(crate) window: usize,
    pub(crate) message: u32,
    pub(crate) wparam: usize,
    pub(crate) lparam: usize,
    pub(crate) time: u32,
    pub(crate) point: [i32; 2],
}

#[repr(C)]
pub(crate) struct Class {
    pub(crate) style: u32,
    pub(crate) procedure: unsafe extern "system" fn(usize, u32, usize, usize) -> usize,
    pub(crate) extra: [i32; 2],
    pub(crate) instance: usize,
    pub(crate) icon: usize,
    pub(crate) cursor: usize,
    pub(crate) background: usize,
    pub(crate) menu: *const u16,
    pub(crate) name: *const u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct Entry {
    pub(crate) key: usize,
    pub(crate) overlapped: usize,
    pub(crate) internal: usize,
    pub(crate) bytes: u32,
}

pub(crate) type AcceptEx =
    unsafe extern "system" fn(usize, usize, *mut u8, u32, u32, u32, *mut u32, *mut Overlapped) -> i32;
pub(crate) type ConnectEx =
    unsafe extern "system" fn(usize, *const u8, i32, *const u8, u32, *mut u32, *mut Overlapped) -> i32;
pub(crate) type DisconnectEx = unsafe extern "system" fn(usize, *mut Overlapped, u32, u32) -> i32;
pub(crate) type Addresses =
    unsafe extern "system" fn(*const u8, u32, u32, u32, *mut *const u8, *mut i32, *mut *const u8, *mut i32);
pub(crate) type Routine = unsafe extern "system" fn(u32, u32, *mut Overlapped, u32);

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    pub(crate) fn WSAStartup(version: u16, data: *mut u8) -> i32;
    pub(crate) fn WSAGetLastError() -> i32;
    pub(crate) fn socket(family: i32, kind: i32, protocol: i32) -> usize;
    pub(crate) fn closesocket(socket: usize) -> i32;
    pub(crate) fn bind(socket: usize, address: *const u8, length: i32) -> i32;
    pub(crate) fn listen(socket: usize, backlog: i32) -> i32;
    pub(crate) fn accept(socket: usize, address: *mut u8, length: *mut i32) -> usize;
    pub(crate) fn connect(socket: usize, address: *const u8, length: i32) -> i32;
    pub(crate) fn getsockname(socket: usize, address: *mut u8, length: *mut i32) -> i32;
    pub(crate) fn getpeername(socket: usize, address: *mut u8, length: *mut i32) -> i32;
    pub(crate) fn getsockopt(socket: usize, level: i32, option: i32, value: *mut i32, length: *mut i32) -> i32;
    pub(crate) fn send(socket: usize, buffer: *const u8, length: i32, flags: i32) -> i32;
    pub(crate) fn recv(socket: usize, buffer: *mut u8, length: i32, flags: i32) -> i32;
    pub(crate) fn sendto(socket: usize, buffer: *const u8, length: i32, flags: i32, to: *const u8, size: i32) -> i32;
    pub(crate) fn ioctlsocket(socket: usize, command: u32, argument: *mut u32) -> i32;
    pub(crate) fn select(
        n: i32,
        read: *mut FdSet,
        write: *mut FdSet,
        except: *mut FdSet,
        timeout: *const [i32; 2],
    ) -> i32;
    pub(crate) fn WSACreateEvent() -> usize;
    pub(crate) fn WSACloseEvent(event: usize) -> i32;
    pub(crate) fn WSAResetEvent(event: usize) -> i32;
    pub(crate) fn WSAEventSelect(socket: usize, event: usize, events: i32) -> i32;
    pub(crate) fn WSAEnumNetworkEvents(socket: usize, event: usize, out: *mut [u32; 11]) -> i32;
    pub(crate) fn WSAAsyncSelect(socket: usize, window: usize, message: u32, events: i32) -> i32;
    pub(crate) fn WSAAsyncGetHostByName(
        window: usize,
        message: u32,
        name: *const c_char,
        buffer: *mut u8,
        size: i32,
    ) -> usize;
    pub(crate) fn WSAIoctl(
        socket: usize,
        code: u32,
        input: *const u8,
        input_length: u32,
        output: *mut usize,
        output_length: u32,
        returned: *mut u32,
        overlapped: usize,
        routine: usize,
    ) -> i32;
    pub(crate) fn WSASend(
        socket: usize,
        buffers: *const Buffer,
        count: u32,
        sent: *mut u32,
        flags: u32,
        overlapped: *mut Overlapped,
        routine: Option<Routine>,
    ) -> i32;
    pub(crate) fn WSARecv(
        socket: usize,
        buffers: *const Buffer,
        count: u32,
        received: *mut u32,
        flags: *mut u32,
        overlapped: *mut Overlapped,
        routine: Option<Routine>,
    ) -> i32;
    pub(crate) fn WSARecvFrom(
        socket: usize,
        buffers: *const Buffer,
        count: u32,
        received: *mut u32,
        flags: *mut u32,
        from: *mut u8,
        length: *mut i32,
        overlapped: *mut Overlapped,
        routine: Option<Routine>,
    ) -> i32;
    pub(crate) fn WSAGetOverlappedResult(
        socket: usize,
        overlapped: *mut Overlapped,
        bytes: *mut u32,
        wait: i32,
        flags: *mut u32,
    ) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    pub(crate) fn CreateIoCompletionPort(file: usize, port: usize, key: usize, threads: u32) -> usize;
    pub(crate) fn GetQueuedCompletionStatus(
        port: usize,
        bytes: *mut u32,
        key: *mut usize,
        overlapped: *mut *mut Overlapped,
        ms: u32,
    ) -> i32;
    pub(crate) fn GetQueuedCompletionStatusEx(
        port: usize,
        entries: *mut Entry,
        count: u32,
        removed: *mut u32,
        ms: u32,
        alertable: i32,
    ) -> i32;
    pub(crate) fn PostQueuedCompletionStatus(port: usize, bytes: u32, key: usize, overlapped: usize) -> i32;
    pub(crate) fn CloseHandle(handle: usize) -> i32;
    pub(crate) fn CancelIoEx(handle: usize, overlapped: *mut Overlapped) -> i32;
    pub(crate) fn ReadFile(
        handle: usize,
        buffer: *mut u8,
        length: u32,
        read: *mut u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    pub(crate) fn GetLastError() -> u32;
    pub(crate) fn WaitForSingleObject(handle: usize, ms: u32) -> u32;
    pub(crate) fn SleepEx(ms: u32, alertable: i32) -> u32;
    pub(crate) fn VirtualAlloc(at: *mut c_void, size: usize, kind: u32, protection: u32) -> *mut u8;
    pub(crate) fn VirtualFree(at: *mut u8, size: usize, kind: u32) -> i32;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    pub(crate) fn RegisterClassW(class: *const Class) -> u16;
    pub(crate) fn CreateWindowExW(
        extended: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: usize,
        menu: usize,
        instance: usize,
        parameter: usize,
    ) -> usize;
    pub(crate) fn DefWindowProcW(window: usize, message: u32, wparam: usize, lparam: usize) -> usize;
    pub(crate) fn PeekMessageW(message: *mut Message, window: usize, first: u32, last: u32, remove: u32) -> i32;
    pub(crate) fn DestroyWindow(window: usize) -> i32;
}

pub(crate) const FIONBIO: u32 = 0x8004_667E;
pub(crate) const WOULD_BLOCK: i32 = 10035;
pub(crate) const PENDING: i32 = 997;
pub(crate) const FD_READ: i32 = 1;
pub(crate) const FD_WRITE: i32 = 2;
pub(crate) const FD_ACCEPT: i32 = 8;
pub(crate) const FD_CONNECT: i32 = 0x10;
pub(crate) const FD_CLOSE: i32 = 0x20;
pub(crate) const NOTICE: u32 = 0x400 + 1;
pub(crate) const HOST: u32 = 0x400 + 2;
pub(crate) const NOTHING: Overlapped = Overlapped { internal: 0, high: 0, offset: 0, event: 0 };

/// A step that fails is named, so that a failing test says where.
pub(crate) fn step(line: u32, ok: bool) -> bool {
    if !ok {
        println!("net step {line} failed, error {}", unsafe { WSAGetLastError() });
    }
    ok
}

pub(crate) fn said(what: &str, ok: bool) {
    println!("net {what} {}", if ok { "ok" } else { "failed" });
}

/// The address `127.0.0.1:port` or `10.0.2.2:port`.
pub(crate) fn address(ip: [u8; 4], port: u16) -> [u8; 16] {
    let mut a = [0u8; 16];
    a[0] = 2;
    a[2..4].copy_from_slice(&port.to_be_bytes());
    a[4..8].copy_from_slice(&ip);
    a
}

pub(crate) unsafe fn listener() -> (usize, [u8; 16]) {
    unsafe {
        let server = socket(2, 1, 6);
        let (mut at, mut length) = (address([127, 0, 0, 1], 0), 16);
        bind(server, at.as_ptr(), 16);
        listen(server, 4);
        getsockname(server, at.as_mut_ptr(), &mut length);
        (server, at)
    }
}

/// A connected pair over loopback: (client, accepted).
pub(crate) unsafe fn pair() -> (usize, usize) {
    unsafe {
        let (server, at) = listener();
        let client = socket(2, 1, 6);
        connect(client, at.as_ptr(), 16);
        let peer = accept(server, null_mut(), null_mut());
        closesocket(server);
        (client, peer)
    }
}

pub(crate) fn set_of(socket: usize) -> FdSet {
    let mut set = FdSet { count: 1, sockets: [0; 64] };
    set.sockets[0] = socket;
    set
}

pub(crate) unsafe fn socket_error(socket: usize) -> i32 {
    let (mut value, mut length) = (-1, 4);
    unsafe { getsockopt(socket, 0xFFFF, 0x1007, &mut value, &mut length) };
    value
}

pub(crate) unsafe fn nonblocking(socket: usize) {
    let mut on = 1;
    unsafe { ioctlsocket(socket, FIONBIO, &mut on) };
}

/// A connection that does not wait: (the call said it would block, writable, exceptional, SO_ERROR).
pub(crate) unsafe fn begin(to: &[u8; 16]) -> (usize, bool, bool, bool, i32) {
    unsafe {
        let client = socket(2, 1, 6);
        nonblocking(client);
        let would = connect(client, to.as_ptr(), 16) == -1 && WSAGetLastError() == WOULD_BLOCK;
        let (mut write, mut except) = (set_of(client), set_of(client));
        select(0, null_mut(), &mut write, &mut except, &[6, 0]);
        let error = socket_error(client);
        (client, would, write.count == 1, except.count == 1, error)
    }
}
