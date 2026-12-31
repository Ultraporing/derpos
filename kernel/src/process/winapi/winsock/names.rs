//! getaddrinfo, getnameinfo, gethostbyname and gethostname. Names are looked up by the kernel's resolver (A records
//! only); `localhost` and this machine's name need no network. The results lie in blocks of the program's heap that
//! are used again, their number bounded.

use super::*;
use crate::net;

/// One `addrinfo` with its address and canonical name, and the fixed places inside it.
const BLOCK: u64 = 640;
/// The room of `inet_ntoa`'s text.
const TEXT: u64 = 16;
const AT_ADDRESS: u64 = 64;
const AT_NAME: u64 = 96;
/// The longest name that is looked up, and the most blocks and threads with buffers of their own.
const NAME: u64 = 256;
const BLOCKS: usize = 256;
const THREADS: usize = 64;
const AI_PASSIVE: u32 = 1;
const AI_CANONNAME: u32 = 2;
const AI_NUMERICHOST: u32 = 4;
const WSATYPE_NOT_FOUND: u32 = 10109;
const NOT_ENOUGH_MEMORY: u32 = 8;

type Answer = Result<u64, (u32, u64)>;

#[derive(Default)]
pub(super) struct Memory {
    /// Every block made, and whether a result holds it.
    blocks: Vec<(u64, bool)>,
    /// Per thread: the buffer of `inet_ntoa` and `gethostbyname`.
    scratch: Vec<(u32, u64)>,
    /// The last handle of a `WSAAsyncGet...` call.
    lookups: u64,
}

impl Memory {
    /// Handles are 16 bit and not 0.
    fn next_lookup(&mut self) -> u64 {
        self.lookups = self.lookups % 0xFFFF + 1;
        self.lookups
    }
}

/// The port of a service given as a number, or as one of the usual names.
fn port_of(service: &str) -> Option<u16> {
    if !service.is_empty() && service.bytes().all(|b| b.is_ascii_digit()) {
        return service.parse().ok();
    }
    Some(match service {
        "ftp" => 21,
        "ssh" => 22,
        "telnet" => 23,
        "smtp" => 25,
        "domain" => 53,
        "http" => 80,
        "pop3" => 110,
        "ntp" => 123,
        "imap" => 143,
        "https" => 443,
        _ => return None,
    })
}

/// What a name stands for without the network: (IPv6, address).
fn known_name(name: &str) -> Option<Vec<(bool, [u8; 16])>> {
    for family in [AF_INET, AF_INET6] {
        if let Some((bytes, _)) = pton(family, name) {
            return Some(alloc::vec![(family == AF_INET6, bytes)]);
        }
    }
    if name.eq_ignore_ascii_case("localhost") {
        return Some(alloc::vec![loopback(false), loopback(true)]);
    }
    if name.eq_ignore_ascii_case(HOST_NAME) {
        return Some(alloc::vec![net::own_ip().map_or(loopback(false), v4)]);
    }
    None
}

fn v4(ip: [u8; 4]) -> (bool, [u8; 16]) {
    let mut bytes = [0u8; 16];
    bytes[..4].copy_from_slice(&ip);
    (false, bytes)
}

fn loopback(v6: bool) -> (bool, [u8; 16]) {
    let mut bytes = [0u8; 16];
    if v6 {
        bytes[15] = 1;
        return (true, bytes);
    }
    v4([127, 0, 0, 1])
}

impl Process {
    /// `inet_ntoa`'s text: behind the thread's `hostent`, which `gethostbyname` fills anew (0 without memory).
    pub(super) fn address_text_buffer(&mut self) -> u64 {
        match self.thread_scratch() {
            0 => 0,
            at => at + BLOCK,
        }
    }

    /// A buffer that belongs to the calling thread (0 without memory).
    pub(super) fn thread_scratch(&mut self) -> u64 {
        let tid = task::current_tid();
        if let Some(&(_, at)) = self.winx.wsa.memory.scratch.iter().find(|s| s.0 == tid) {
            return at;
        }
        // threads past the limit share the first one's
        if self.winx.wsa.memory.scratch.len() >= THREADS {
            return self.winx.wsa.memory.scratch[0].1;
        }
        let at = self.heap_alloc(BLOCK + TEXT);
        if at != 0 {
            self.winx.wsa.memory.scratch.push((tid, at));
        }
        at
    }

    fn take_block(&mut self) -> Option<u64> {
        let free = self.winx.wsa.memory.blocks.iter().position(|b| !b.1);
        let at = match free {
            Some(i) => {
                self.winx.wsa.memory.blocks[i].1 = true;
                self.winx.wsa.memory.blocks[i].0
            }
            None if self.winx.wsa.memory.blocks.len() < BLOCKS => {
                let at = self.heap_alloc(BLOCK);
                if at == 0 {
                    return None;
                }
                self.winx.wsa.memory.blocks.push((at, true));
                at
            }
            None => return None,
        };
        self.accessible(at, BLOCK, true).then(|| {
            usercopy::fill(at, 0, BLOCK as usize);
            at
        })
    }

    /// A text of the program: the name or the service of a lookup.
    fn lookup_text(&mut self, address: u64, wide: bool) -> Result<Option<String>, u32> {
        if address == 0 {
            return Ok(None);
        }
        let text = if wide { self.wide(address, NAME) } else { self.cstr(address, NAME) };
        text.map(Some).ok_or(WSAHOST_NOT_FOUND)
    }

    /// The addresses of a name: (IPv6, address).
    fn addresses(&mut self, name: &str, numeric: bool) -> Result<Vec<(bool, [u8; 16])>, u32> {
        if let Some(found) = known_name(name) {
            let is_number = pton(AF_INET, name).is_some() || pton(AF_INET6, name).is_some();
            if is_number || !numeric {
                return Ok(found);
            }
        }
        if numeric {
            return Err(WSAHOST_NOT_FOUND);
        }
        self.resolve_name(name).map(|ip| alloc::vec![v4(ip)]).map_err(|_| WSAHOST_NOT_FOUND)
    }

    /// `getaddrinfo(node, service, &hints, &result)`.
    fn address_info(&mut self, a: [u64; 4], wide: bool) -> Result<(), u32> {
        self.started()?;
        if !self.put_value(a[3], 0) {
            return Err(WSAEFAULT);
        }
        let node = self.lookup_text(a[0], wide)?;
        let service = self.lookup_text(a[1], wide)?;
        if a[2] != 0 && !self.accessible(a[2], 16, false) {
            return Err(WSAEFAULT);
        }
        // checked: the four numbers lie in the program's memory
        let [flags, family, kind, protocol] =
            if a[2] == 0 { [0; 4] } else { [0, 4, 8, 12].map(|at| self.peek32(a[2] + at)) };
        if !matches!(u64::from(family), 0 | AF_INET | AF_INET6) {
            return Err(WSAEAFNOSUPPORT);
        }
        let port = match &service {
            Some(text) => port_of(text).ok_or(WSATYPE_NOT_FOUND)?,
            None => 0,
        };
        let found = match &node {
            Some(name) => self.addresses(name, flags & AI_NUMERICHOST != 0)?,
            None if service.is_none() => return Err(WSAHOST_NOT_FOUND),
            None if flags & AI_PASSIVE != 0 => alloc::vec![v4([0; 4]), (true, [0; 16])],
            None => alloc::vec![loopback(false), loopback(true)],
        };
        let wanted = |v6: bool| family == 0 || (u64::from(family) == AF_INET6) == v6;
        let found: Vec<_> = found.into_iter().filter(|&(v6, _)| wanted(v6)).collect();
        if found.is_empty() {
            return Err(WSANO_DATA);
        }
        // from the last to the first, so that each entry knows the next
        let mut next = 0;
        for (i, &(v6, bytes)) in found.iter().enumerate().rev() {
            let Some(at) = self.take_block() else {
                self.free_info(next);
                return Err(NOT_ENOUGH_MEMORY);
            };
            let size = self.ptr_size();
            let length = if v6 { 28 } else { 16 };
            let family = if v6 { AF_INET6 as u32 } else { AF_INET as u32 };
            for (j, value) in [flags, family, kind, protocol].into_iter().enumerate() {
                self.store_dword(at + j as u64 * 4, value);
            }
            self.put_value(at + 16, length);
            if let Some(name) = node.as_ref().filter(|_| i == 0 && flags & AI_CANONNAME != 0) {
                let written = if wide {
                    self.put_wide(at + AT_NAME, NAME, name)
                } else {
                    self.put_narrow(at + AT_NAME, NAME, name)
                };
                if written == name.encode_utf16().count() as u64 || written == name.len() as u64 {
                    let pointer = self.program_pointer(at + AT_NAME);
                    self.put_value(at + 16 + size, pointer);
                }
            }
            let mut address = [0u8; 28];
            address[..2].copy_from_slice(&(family as u16).to_le_bytes());
            address[2..4].copy_from_slice(&port.to_be_bytes());
            if v6 {
                address[8..24].copy_from_slice(&bytes);
            } else {
                address[4..8].copy_from_slice(&bytes[..4]);
            }
            let _ = self.copy_out(at + AT_ADDRESS, &address[..length as usize]);
            let pointer = self.program_pointer(at + AT_ADDRESS);
            self.put_value(at + 16 + 2 * size, pointer);
            let pointer = self.program_pointer(next);
            self.put_value(at + 16 + 3 * size, pointer);
            next = at;
        }
        let pointer = self.program_pointer(next);
        self.put_value(a[3], pointer);
        Ok(())
    }

    /// `freeaddrinfo`: only blocks this layer handed out are taken back.
    fn free_info(&mut self, mut at: u64) {
        for _ in 0..8 {
            let Some(block) = self.winx.wsa.memory.blocks.iter_mut().find(|b| b.0 == at && b.1) else { return };
            block.1 = false;
            at = self.pointer_at(at + 16 + 3 * self.ptr_size());
        }
    }

    /// The bytes `write_host` needs.
    fn host_room(name: &str) -> u64 {
        AT_NAME + 32 + name.len() as u64 + 1
    }

    /// A `hostent` at `at` (writable for `host_room` bytes): the structure, the list of aliases (empty), the list
    /// of addresses, the address, the name.
    fn write_host(&mut self, at: u64, name: &str, ip: [u8; 16]) {
        usercopy::fill(at, 0, Self::host_room(name) as usize);
        let size = self.ptr_size();
        let (aliases, list, value, text) = (at + 64, at + 80, at + 112, at + AT_NAME + 32);
        let _ = self.copy_out(value, &ip[..4]);
        self.put_narrow(text, NAME, name);
        let pointer = self.program_pointer(value);
        self.put_value(list, pointer);
        let [name_at, aliases, list] = [text, aliases, list].map(|p| self.program_pointer(p));
        self.put_value(at, name_at);
        self.put_value(at + size, aliases);
        self.store_dword(at + 2 * size, AF_INET as u32 | 4 << 16);
        let addresses_at = if self.narrow() { 12 } else { 24 };
        self.put_value(at + addresses_at, list);
    }

    /// The name asked for (none: this machine) and its first IPv4 address.
    fn host_of(&mut self, address: u64) -> Result<(String, [u8; 16]), u32> {
        let mut name = self.lookup_text(address, false)?.unwrap_or_default();
        if name.is_empty() {
            name = String::from(HOST_NAME);
        }
        let ip = self.addresses(&name, false)?.into_iter().find(|a| !a.0).ok_or(WSANO_DATA)?.1;
        Ok((name, ip))
    }

    /// `gethostbyname(name)`: a `hostent` in the thread's buffer.
    fn host_by_name(&mut self, address: u64) -> Result<u64, u32> {
        self.started()?;
        let (name, ip) = self.host_of(address)?;
        let at = self.thread_scratch();
        if at == 0 || !self.accessible(at, BLOCK, true) {
            return Err(NOT_ENOUGH_MEMORY);
        }
        self.write_host(at, &name, ip);
        Ok(self.program_pointer(at))
    }

    /// `WSAAsyncGet...By...(window, message, ..., buffer, size)`: the answer comes as a message with the handle and
    /// `WSAMAKEASYNCREPLY(length, error)`. The lookup is made at once, in the call, so there is nothing to cancel.
    /// Only hosts by name are known; there is no database of addresses, services or protocols.
    fn async_lookup(&mut self, rsp: u64, name: &str, a: [u64; 4]) -> Result<u64, u32> {
        self.started()?;
        let window = window_of(self, a[0]).ok_or(WSAEINVAL)?;
        let (length, error) = match name {
            "WSAAsyncGetHostByName" => {
                let size = self.stack_argument(rsp, 0) & 0xFFFF_FFFF;
                match self.host_of(a[2]) {
                    Ok((host, ip)) => {
                        let needed = Self::host_room(&host);
                        if needed > size {
                            (needed, 10055) // WSAENOBUFS
                        } else if !self.accessible(a[3], needed, true) {
                            return Err(WSAEFAULT);
                        } else {
                            self.write_host(a[3], &host, ip);
                            (needed, 0)
                        }
                    }
                    Err(error) => (0, error),
                }
            }
            "WSAAsyncGetHostByAddr" => (0, WSAHOST_NOT_FOUND),
            _ => (0, WSANO_DATA),
        };
        let handle = self.winx.wsa.memory.next_lookup();
        let lparam = length & 0xFFFF | u64::from(error) << 16;
        if crate::gui::native::post_if_room(window, a[1] as u32, handle, lparam) { Ok(handle) } else { Err(10055) }
    }

    /// `getnameinfo(&address, size, host, room, service, room, flags)`: numbers only.
    fn name_info(&mut self, rsp: u64, a: [u64; 4]) -> Result<(), u32> {
        const NI_NAMEREQD: u64 = 4;
        self.started()?;
        let raw = self.address_at(a[0], a[1])?;
        let [service, service_room, flags] = [0, 1, 2].map(|i| self.stack_argument(rsp, i));
        if flags & NI_NAMEREQD != 0 {
            return Err(WSAHOST_NOT_FOUND);
        }
        let v6 = raw[0] == KERNEL_INET6;
        if raw.len() < if v6 { 28 } else { 16 } || !v6 && u64::from(raw[0]) != AF_INET {
            return Err(WSAEAFNOSUPPORT);
        }
        let mut bytes = [0u8; 16];
        let at = if v6 { 8..24 } else { 4..8 };
        let length = at.len();
        bytes[..length].copy_from_slice(&raw[at]);
        let host = ntop(if v6 { AF_INET6 } else { AF_INET }, bytes);
        let port = u16::from_be_bytes([raw[2], raw[3]]).to_string();
        for (out, room, text) in [(a[2], a[3], host), (service, service_room, port)] {
            if out != 0 && self.put_narrow(out, room & 0xFFFF_FFFF, &text) != text.len() as u64 {
                return Err(WSAEFAULT);
            }
        }
        Ok(())
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Option<Answer> {
    Some(match name {
        // these return the error itself
        "getaddrinfo" | "GetAddrInfoW" => {
            let error = p.address_info(a, name.ends_with('W')).err().unwrap_or(0);
            p.set_error(error);
            Ok(u64::from(error))
        }
        "getnameinfo" => {
            let error = p.name_info(rsp, a).err().unwrap_or(0);
            p.set_error(error);
            Ok(u64::from(error))
        }
        "freeaddrinfo" | "FreeAddrInfoW" => {
            p.free_info(a[0]);
            Ok(0)
        }
        "gethostbyname" => p.host_by_name(a[0]).map_err(|e| (e, 0)),
        "WSAAsyncGetHostByName"
        | "WSAAsyncGetHostByAddr"
        | "WSAAsyncGetServByName"
        | "WSAAsyncGetServByPort"
        | "WSAAsyncGetProtoByName"
        | "WSAAsyncGetProtoByNumber" => p.async_lookup(rsp, name, a).map_err(|e| (e, 0)),
        // the lookup was over before the call that asked for it returned
        "WSACancelAsyncRequest" => {
            let done = a[0] != 0 && a[0] <= p.winx.wsa.memory.lookups;
            Err((if done { 10037 } else { WSAEINVAL }, SOCKET_ERROR))
        }
        "gethostbyaddr" => Err((WSAHOST_NOT_FOUND, 0)),
        "gethostname" => match p.started() {
            Err(e) => Err((e, SOCKET_ERROR)),
            Ok(()) if p.put_narrow(a[0], a[1] & 0xFFFF_FFFF, HOST_NAME) != HOST_NAME.len() as u64 => {
                Err((WSAEFAULT, SOCKET_ERROR))
            }
            Ok(()) => Ok(0),
        },
        _ => return None,
    })
}

pub(super) fn selftest() -> bool {
    port_of("80") == Some(80)
        && port_of("https") == Some(443)
        && port_of("70000").is_none()
        && port_of("").is_none()
        && known_name("127.0.0.1").is_some_and(|a| a.len() == 1 && !a[0].0)
        && known_name("LocalHost").is_some_and(|a| a.len() == 2)
        && known_name("example.org").is_none()
}
