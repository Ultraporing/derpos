//! `ws2_32` for programs that start the network and may live without it (#34): the start-up and the byte order and
//! address text functions work, there is no network, so no socket can be made and every call on a socket number says
//! so. There is nothing to connect to: a program that needs the network learns that from the error codes and not from
//! a stop of the program.

use super::*;
use alloc::format;

const SOCKET_ERROR: u64 = u64::MAX;
const INVALID_SOCKET: u64 = u64::MAX;
const WSAEINVAL: u32 = 10022;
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

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let fails = |p: &mut Process, error: u32, value: u64| {
        p.win_error = error;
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
        "WSAGetLastError" => Done::Return(u64::from(p.win_error)),
        "WSASetLastError" => {
            p.win_error = a[0] as u32;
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
        "socket" | "WSASocketW" => {
            if p.winx.sockets == 0 {
                return fails(p, WSANOTINITIALISED, INVALID_SOCKET);
            }
            let family = a[0] as u32 as u64;
            let error = if matches!(family, AF_INET | AF_INET6) { WSAENETDOWN } else { WSAEAFNOSUPPORT };
            fails(p, error, INVALID_SOCKET)
        }
        "accept" => fails(p, WSAENOTSOCK, INVALID_SOCKET),
        // a socket number was never given out
        "closesocket" | "connect" | "bind" | "listen" | "send" | "recv" | "sendto" | "recvfrom" | "shutdown"
        | "setsockopt" | "getsockopt" | "ioctlsocket" | "getsockname" | "getpeername" | "WSAIoctl"
        | "WSAEventSelect" | "WSAPoll" => {
            let error = if p.winx.sockets == 0 { WSANOTINITIALISED } else { WSAENOTSOCK };
            fails(p, error, SOCKET_ERROR)
        }
        // select(nfds, read, write, except, timeout): no socket can be in a set
        "select" => {
            let error = if p.winx.sockets == 0 { WSANOTINITIALISED } else { WSAEINVAL };
            fails(p, error, SOCKET_ERROR)
        }
        // getaddrinfo(node, service, hints, &result): there is no name service
        "getaddrinfo" => {
            p.store_qword(a[3], 0);
            p.win_error = WSAHOST_NOT_FOUND;
            Done::Return(u64::from(WSAHOST_NOT_FOUND))
        }
        "freeaddrinfo" => Done::Return(0),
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
}
