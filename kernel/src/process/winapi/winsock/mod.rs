//! `ws2_32` and `wsock32` (#312): Winsock on the sockets the Linux programs use (`process/sock`), with the same
//! rights and limits: TCP and UDP over IPv4, loopback over IPv4 and IPv6, and the network reaching a program only
//! if it was started with `--listen`. Here are the start-up and the address text functions; `io.rs` has the socket
//! calls, `options.rs` the options and ioctls, `ready.rs` select, WSAPoll and the event objects, `names.rs` the
//! name lookups. The same code serves 32 bit programs: `ptr_size` and the helpers below know their structures.
//! Every pointer and length comes from the program and is checked.

mod io;
mod names;
mod options;
mod ready;

use super::*;
use alloc::format;
use alloc::string::{String, ToString};
use core::net::{Ipv4Addr, Ipv6Addr};

const SOCKET_ERROR: u64 = u64::MAX;
const INVALID_SOCKET: u64 = u64::MAX;
const WSAEINTR: u32 = 10004;
const WSAEACCES: u32 = 10013;
const WSAEFAULT: u32 = 10014;
const WSAEINVAL: u32 = 10022;
const WSAEMFILE: u32 = 10024;
const WSAEWOULDBLOCK: u32 = 10035;
const WSAENOTSOCK: u32 = 10038;
const WSAEMSGSIZE: u32 = 10040;
const WSAENOPROTOOPT: u32 = 10042;
const WSAEPROTONOSUPPORT: u32 = 10043;
const WSAEOPNOTSUPP: u32 = 10045;
const WSAEAFNOSUPPORT: u32 = 10047;
const WSAENOBUFS: u32 = 10055;
const WSAETIMEDOUT: u32 = 10060;
const WSAVERNOTSUPPORTED: u32 = 10092;
const WSANOTINITIALISED: u32 = 10093;
const WSAHOST_NOT_FOUND: u32 = 11001;
const WSANO_DATA: u32 = 11004;
const INVALID_PARAMETER: u32 = 87;
const AF_INET: u64 = 2;
/// Windows' number of IPv6; inside the kernel it is Linux' (`KERNEL_INET6`).
const AF_INET6: u64 = 23;
const KERNEL_INET6: u8 = 10;
const HOST_NAME: &str = "derpos";

/// What a process keeps about Winsock.
#[derive(Default)]
pub(super) struct Wsa {
    /// WSAStartup calls not yet matched by WSACleanup.
    started: u32,
    ready: ready::Events,
    memory: names::Memory,
    /// The calls that wait: thread, descriptor, and whether the socket was closed meanwhile.
    waiting: Vec<(u32, u64, bool)>,
}

impl Wsa {
    /// Is the socket the thread waits for closed?
    pub(super) fn cancelled(&self, tid: u32) -> bool {
        self.waiting.iter().any(|w| w.0 == tid && w.2)
    }

    /// The socket is closed: whoever waits for it gives up.
    pub(super) fn cancel(&mut self, descriptor: u64) {
        self.waiting.iter_mut().filter(|w| w.1 == descriptor).for_each(|w| w.2 = true);
    }
}

/// The Winsock error for an error of the sockets (a Linux error number, negative).
fn wsa_error(error: i64) -> u32 {
    match -error {
        4 => WSAEINTR,
        9 | 88 => WSAENOTSOCK,
        11 => WSAEWOULDBLOCK,
        12 => WSAENOBUFS,
        13 => WSAEACCES,
        14 => WSAEFAULT,
        24 => WSAEMFILE,
        32 => 10058, // WSAESHUTDOWN
        89 => 10039, // WSAEDESTADDRREQ
        90 => WSAEMSGSIZE,
        92 => WSAENOPROTOOPT,
        93 => WSAEPROTONOSUPPORT,
        95 => WSAEOPNOTSUPP,
        97 => WSAEAFNOSUPPORT,
        98 => 10048,  // WSAEADDRINUSE
        99 => 10049,  // WSAEADDRNOTAVAIL
        101 => 10051, // WSAENETUNREACH
        104 => 10054, // WSAECONNRESET
        106 => 10056, // WSAEISCONN
        107 => 10057, // WSAENOTCONN
        110 => WSAETIMEDOUT,
        111 => 10061, // WSAECONNREFUSED
        _ => WSAEINVAL,
    }
}

impl Process {
    /// Is it a 32 bit program, whose pointers and `SOCKET`s have 4 bytes?
    fn narrow(&self) -> bool {
        self.win32.is_some()
    }

    fn ptr_size(&self) -> u64 {
        if self.narrow() { 4 } else { 8 }
    }

    /// A pointer a structure of the program holds, as the kernel sees it (0 stays 0).
    fn pointer_at(&mut self, address: u64) -> u64 {
        match self.value_at(address) {
            0 => 0,
            value if self.narrow() => BASE + value,
            value => value,
        }
    }

    /// A pointer sized number of the program (a `SOCKET`, a `size_t`).
    fn value_at(&mut self, address: u64) -> u64 {
        if self.narrow() { u64::from(self.peek32(address)) } else { self.peek64(address) }
    }

    /// A pointer as the program knows it.
    fn program_pointer(&self, pointer: u64) -> u64 {
        if pointer != 0 && self.narrow() { pointer - BASE } else { pointer }
    }

    /// Stores a pointer sized number; false if the program cannot be written there.
    fn put_value(&mut self, address: u64, value: u64) -> bool {
        let bytes = value.to_le_bytes();
        let size = self.ptr_size() as usize;
        self.copy_out(address, &bytes[..size]).is_ok()
    }

    /// Runs `call`, which may wait for these sockets: `closesocket` in another thread ends its wait.
    fn blocking<T>(&mut self, descriptors: &[u64], call: impl FnOnce(&mut Self) -> T) -> T {
        let tid = task::current_tid();
        self.winx.wsa.waiting.extend(descriptors.iter().map(|&d| (tid, d, false)));
        let result = call(self);
        // a thread waits in one call at a time
        self.winx.wsa.waiting.retain(|w| w.0 != tid);
        result
    }

    /// Fails after a wait if the socket was closed during it.
    fn still_open(&self) -> Result<(), u32> {
        if self.winx.wsa.cancelled(task::current_tid()) { Err(WSAEINTR) } else { Ok(()) }
    }

    fn started(&self) -> Result<(), u32> {
        if self.winx.wsa.started == 0 { Err(WSANOTINITIALISED) } else { Ok(()) }
    }
}

/// `inet_addr`: four decimal numbers (the forms with fewer parts are rare and refused), network byte order; None
/// is INADDR_NONE.
fn parse_address(text: &str) -> Option<u32> {
    let mut bytes = [0u8; 4];
    let mut parts = text.split('.');
    for byte in &mut bytes {
        let part = parts.next().filter(|s| !s.is_empty() && s.len() <= 3 && s.bytes().all(|b| b.is_ascii_digit()))?;
        *byte = part.parse().ok()?;
    }
    parts.next().is_none().then(|| u32::from_le_bytes(bytes))
}

/// The bytes of an address of `family` as `inet_pton` reads it from text.
fn pton(family: u64, text: &str) -> Option<([u8; 16], usize)> {
    let mut bytes = [0u8; 16];
    match family {
        AF_INET => bytes[..4].copy_from_slice(&parse_address(text)?.to_le_bytes()),
        _ => bytes = text.parse::<Ipv6Addr>().ok()?.octets(),
    }
    Some((bytes, if family == AF_INET { 4 } else { 16 }))
}

/// The text of an address, as `inet_ntop` writes it.
fn ntop(family: u64, bytes: [u8; 16]) -> String {
    match family {
        AF_INET => Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]).to_string(),
        _ => Ipv6Addr::from(bytes).to_string(),
    }
}

/// `inet_pton` and `InetPtonW`: 1 stored, 0 no address, -1 an unknown family.
fn address_from_text(p: &mut Process, a: [u64; 4], wide: bool) -> Result<u64, u32> {
    let family = a[0] as u32 as u64;
    if !matches!(family, AF_INET | AF_INET6) {
        return Err(WSAEAFNOSUPPORT);
    }
    let text = if wide { p.wide(a[1], 64) } else { p.cstr(a[1], 64) };
    let Some((bytes, length)) = text.and_then(|t| pton(family, &t)) else { return Ok(0) };
    p.copy_out(a[2], &bytes[..length]).map_err(|_| WSAEFAULT)?;
    Ok(1)
}

/// `inet_ntop` and `InetNtopW(family, address, buffer, characters)`: the buffer.
fn address_to_text(p: &mut Process, a: [u64; 4], wide: bool) -> Result<u64, u32> {
    let family = a[0] as u32 as u64;
    if !matches!(family, AF_INET | AF_INET6) {
        return Err(WSAEAFNOSUPPORT);
    }
    let length = if family == AF_INET { 4 } else { 16 };
    if !p.accessible(a[1], length, false) {
        return Err(WSAEFAULT);
    }
    let mut bytes = [0u8; 16];
    for (i, byte) in bytes.iter_mut().take(length as usize).enumerate() {
        *byte = p.read_byte(a[1] + i as u64).map_err(|_| WSAEFAULT)?;
    }
    let text = ntop(family, bytes);
    let needed = if wide { p.put_wide(a[2], a[3], &text) } else { p.put_narrow(a[2], a[3], &text) };
    if needed != text.len() as u64 {
        return Err(INVALID_PARAMETER);
    }
    Ok(a[2])
}

/// `WSAStartup(version, &data)`: Winsock 2.2 or what is asked for below that; the text fields stay empty (as in
/// current Windows). `WSADATA` of a 32 bit program has its fields in another order.
fn start(p: &mut Process, a: [u64; 4]) -> u64 {
    let requested = a[0] as u16;
    if requested as u8 == 0 {
        return u64::from(WSAVERNOTSUPPORTED);
    }
    let size = if p.narrow() { 400 } else { 408 };
    let version = if requested as u8 > 2 || requested > 0x0202 && requested as u8 == 2 { 0x0202 } else { requested };
    let mut data = [0u8; 408];
    data[0..2].copy_from_slice(&version.to_le_bytes());
    data[2..4].copy_from_slice(&0x0202u16.to_le_bytes());
    if p.copy_out(a[1], &data[..size]).is_err() {
        return u64::from(WSAEFAULT);
    }
    p.winx.wsa.started = p.winx.wsa.started.saturating_add(1);
    0
}

/// The functions that need no socket. None for the others.
fn plain(p: &mut Process, name: &str, a: [u64; 4]) -> Option<Result<u64, (u32, u64)>> {
    Some(match name {
        "WSAStartup" => Ok(start(p, a)),
        "WSACleanup" => match p.started() {
            Ok(()) => {
                p.winx.wsa.started -= 1;
                if p.winx.wsa.started == 0 {
                    p.drop_all_sockets();
                }
                Ok(0)
            }
            Err(e) => Err((e, SOCKET_ERROR)),
        },
        // the error code is the one of GetLastError
        "WSAGetLastError" => Ok(u64::from(p.last_error())),
        "WSASetLastError" => {
            p.set_error(a[0] as u32);
            Ok(0)
        }
        "htons" | "ntohs" => Ok(u64::from((a[0] as u16).swap_bytes())),
        "htonl" | "ntohl" => Ok(u64::from((a[0] as u32).swap_bytes())),
        "inet_addr" => Ok(p.cstr(a[0], 64).and_then(|t| parse_address(&t)).map_or(0xFFFF_FFFF, u64::from)),
        // inet_ntoa(in_addr by value): a buffer of the thread that the next call overwrites
        "inet_ntoa" => {
            let b = (a[0] as u32).to_le_bytes();
            let text = format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3]);
            let buffer = p.address_text_buffer();
            let stored = buffer != 0 && p.put_narrow(buffer, 16, &text) == text.len() as u64;
            Ok(if stored { p.program_pointer(buffer) } else { 0 })
        }
        "inet_pton" | "InetPtonW" => address_from_text(p, a, name.ends_with('W')).map_err(|e| (e, 0xFFFF_FFFF)),
        "inet_ntop" | "InetNtopW" => address_to_text(p, a, name.ends_with('W')).map_err(|e| (e, 0)),
        // there is no database of services or protocols
        "getservbyname" | "getservbyport" | "getprotobyname" | "getprotobynumber" => Err((WSANO_DATA, 0)),
        // asynchronous selection by window messages and overlapped I/O are not there
        "WSAAsyncSelect" | "WSAAsyncGetHostByName" | "WSACancelAsyncRequest" | "WSAGetOverlappedResult" => {
            Err((WSAEOPNOTSUPP, if name == "WSAAsyncSelect" { SOCKET_ERROR } else { 0 }))
        }
        _ => return None,
    })
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let answer = plain(p, name, a)
        .or_else(|| io::call(p, rsp, name, a))
        .or_else(|| options::call(p, rsp, name, a))
        .or_else(|| ready::call(p, rsp, name, a))
        .or_else(|| names::call(p, rsp, name, a));
    match answer {
        Some(Ok(value)) => Done::Return(value),
        Some(Err((error, value))) => {
            p.set_error(error);
            Done::Return(value)
        }
        None => Done::Next,
    }
}

pub(super) fn selftest() -> bool {
    parse_address("127.0.0.1") == Some(0x0100_007F)
        && parse_address("255.255.255.255") == Some(u32::MAX)
        && parse_address("1.2.3").is_none()
        && parse_address("1.2.3.4.5").is_none()
        && parse_address("256.1.1.1").is_none()
        && parse_address("1..2.3").is_none()
        && parse_address("a.b.c.d").is_none()
        && pton(AF_INET6, "::1").is_some_and(|(b, n)| n == 16 && ntop(AF_INET6, b) == "::1")
        && pton(AF_INET, "10.0.0.1").is_some_and(|(b, n)| n == 4 && ntop(AF_INET, b) == "10.0.0.1")
        && pton(AF_INET6, "1:2").is_none()
        && wsa_error(-111) == 10061
        && names::selftest()
}
