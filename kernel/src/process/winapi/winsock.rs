//! `ws2_32` for programs that start the network and may live without it (#34): the start-up and the byte order and
//! address text functions work, there is no network, so no socket can be made and every call on a socket number says
//! so. There is nothing to connect to: a program that needs the network learns that from the error codes and not from
//! a stop of the program.

use super::*;
use alloc::format;
use alloc::string::{String, ToString};
use core::net::{Ipv4Addr, Ipv6Addr};

const SOCKET_ERROR: u64 = u64::MAX;
const INVALID_SOCKET: u64 = u64::MAX;
const WSAEFAULT: u32 = 10014;
const WSAEINVAL: u32 = 10022;
const WSANO_DATA: u32 = 11004;
const INVALID_PARAMETER: u32 = 87;
const WSAENOTSOCK: u32 = 10038;
const WSAEAFNOSUPPORT: u32 = 10047;
const WSAENETDOWN: u32 = 10050;
const WSAVERNOTSUPPORTED: u32 = 10092;
const WSANOTINITIALISED: u32 = 10093;
const WSAHOST_NOT_FOUND: u32 = 11001;
const AF_INET: u64 = 2;
const AF_INET6: u64 = 23;
const HOST_NAME: &str = "derpos";
/// Where `inet_ntoa` leaves its text: the last 16 bytes of the scratch page's string area.
const ADDRESS_TEXT: u64 = SCRATCH + 0x7F0;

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

/// `__WSAFDIsSet(socket, &fd_set)`: whether the set (a count, then 64 sockets) holds the number.
fn is_in_set(p: &mut Process, socket: u64, set: u64) -> u64 {
    let count = p.peek32(set).min(64) as u64;
    (0..count).any(|i| p.peek64(set.wrapping_add(8 + i * 8)) == socket) as u64
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let fails = |p: &mut Process, error: u32, value: u64| {
        p.set_error(error);
        Done::Return(value)
    };
    match name {
        // WSAStartup(version, &data): Winsock 2.2 or what is asked for below that; the text fields stay empty (as in
        // current Windows); a version over 2.2 is taken down to 2.2
        "WSAStartup" => {
            let requested = a[0] as u16;
            if requested as u8 == 0 {
                return Done::Return(u64::from(WSAVERNOTSUPPORTED));
            }
            if !p.accessible(a[1], 408, true) {
                return Done::Return(u64::from(WSAEINVAL));
            }
            let version =
                if requested as u8 > 2 || requested > 0x0202 && requested as u8 == 2 { 0x0202 } else { requested };
            let mut data = [0u8; 408];
            data[0..2].copy_from_slice(&version.to_le_bytes());
            data[2..4].copy_from_slice(&0x0202u16.to_le_bytes());
            // SAFETY: just checked
            unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), a[1] as *mut u8, 408) }
            p.winx.sockets = p.winx.sockets.saturating_add(1);
            Done::Return(0)
        }
        "WSACleanup" => {
            if p.winx.sockets == 0 {
                return fails(p, WSANOTINITIALISED, SOCKET_ERROR);
            }
            p.winx.sockets -= 1;
            Done::Return(0)
        }
        // the error code is the one of GetLastError
        "WSAGetLastError" => Done::Return(u64::from(p.last_error())),
        "WSASetLastError" => {
            p.set_error(a[0] as u32);
            Done::Return(0)
        }
        "htons" | "ntohs" => Done::Return(u64::from((a[0] as u16).swap_bytes())),
        "htonl" | "ntohl" => Done::Return(u64::from((a[0] as u32).swap_bytes())),
        "inet_addr" => Done::Return(p.cstr(a[0], 64).and_then(|t| parse_address(&t)).map_or(0xFFFF_FFFF, u64::from)),
        // inet_ntoa(in_addr by value in rcx): a buffer that the next call overwrites
        "inet_ntoa" => {
            let b = (a[0] as u32).to_le_bytes();
            let text = format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3]);
            if p.put_narrow(ADDRESS_TEXT, 16, &text) != text.len() as u64 {
                return Done::Return(0);
            }
            Done::Return(ADDRESS_TEXT)
        }
        "gethostname" => {
            if p.winx.sockets == 0 {
                return fails(p, WSANOTINITIALISED, SOCKET_ERROR);
            }
            if p.put_narrow(a[0], a[1] & 0xFFFF_FFFF, HOST_NAME) != HOST_NAME.len() as u64 {
                return fails(p, 10014, SOCKET_ERROR); // WSAEFAULT
            }
            Done::Return(0)
        }
        // socket(family, type, protocol), WSASocketW: families that exist, but no network to use them on
        "socket" | "WSASocketA" | "WSASocketW" => {
            if p.winx.sockets == 0 {
                return fails(p, WSANOTINITIALISED, INVALID_SOCKET);
            }
            let family = a[0] as u32 as u64;
            let error = if matches!(family, AF_INET | AF_INET6) { WSAENETDOWN } else { WSAEAFNOSUPPORT };
            fails(p, error, INVALID_SOCKET)
        }
        "accept" | "WSAAccept" => fails(p, WSAENOTSOCK, INVALID_SOCKET),
        // a socket number was never given out
        "closesocket" | "connect" | "bind" | "listen" | "send" | "recv" | "sendto" | "recvfrom" | "shutdown"
        | "setsockopt" | "getsockopt" | "ioctlsocket" | "getsockname" | "getpeername" | "WSAIoctl"
        | "WSAEventSelect" | "WSAPoll" | "WSAConnect" | "WSASend" | "WSARecv" | "WSASendTo" | "WSARecvFrom" => {
            let error = if p.winx.sockets == 0 { WSANOTINITIALISED } else { WSAENOTSOCK };
            fails(p, error, SOCKET_ERROR)
        }
        // select(nfds, read, write, except, timeout): no socket can be in a set
        "select" => {
            let error = if p.winx.sockets == 0 { WSANOTINITIALISED } else { WSAEINVAL };
            fails(p, error, SOCKET_ERROR)
        }
        // getaddrinfo(node, service, hints, &result): there is no name service
        "getaddrinfo" | "GetAddrInfoW" => {
            p.store_qword(a[3], 0);
            p.set_error(WSAHOST_NOT_FOUND);
            Done::Return(u64::from(WSAHOST_NOT_FOUND))
        }
        "freeaddrinfo" | "FreeAddrInfoW" => Done::Return(0),
        "inet_pton" | "InetPtonW" => match address_from_text(p, a, name.ends_with('W')) {
            Ok(value) => Done::Return(value),
            Err(error) => fails(p, error, 0xFFFF_FFFF),
        },
        "inet_ntop" | "InetNtopW" => match address_to_text(p, a, name.ends_with('W')) {
            Ok(buffer) => Done::Return(buffer),
            Err(error) => fails(p, error, 0),
        },
        "__WSAFDIsSet" => Done::Return(is_in_set(p, a[0], a[1])),
        // there is no database of services, protocols or hosts
        "getservbyname" | "getservbyport" | "getprotobyname" | "getprotobynumber" => fails(p, WSANO_DATA, 0),
        "gethostbyaddr" => fails(p, WSAHOST_NOT_FOUND, 0),
        "gethostbyname" => fails(p, WSAHOST_NOT_FOUND, 0),
        _ => Done::Next,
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
}
