//! setsockopt, getsockopt, ioctlsocket and WSAIoctl. What changes nothing here (buffer sizes, keep-alive, Nagle) is
//! accepted; what is not known is refused.

use super::*;
use crate::process::sock::Stage;

const SOL_SOCKET: u32 = 0xFFFF;
const IPPROTO_TCP: u32 = 6;
const IPPROTO_IPV6: u32 = 41;
const SO_ACCEPTCONN: u32 = 2;
const SO_REUSEADDR: u32 = 4;
const SO_KEEPALIVE: u32 = 8;
const SO_BROADCAST: u32 = 0x20;
const SO_LINGER: u32 = 0x80;
const SO_DONTLINGER: u32 = !SO_LINGER;
const SO_EXCLUSIVEADDRUSE: u32 = !SO_REUSEADDR;
const SO_SNDBUF: u32 = 0x1001;
const SO_RCVBUF: u32 = 0x1002;
const SO_SNDTIMEO: u32 = 0x1005;
const SO_RCVTIMEO: u32 = 0x1006;
const SO_ERROR: u32 = 0x1007;
const SO_TYPE: u32 = 0x1008;
const IPV6_V6ONLY: u32 = 27;
const FIONBIO: u32 = 0x8004_667E;
const FIONREAD: u32 = 0x4004_667F;

type Answer = Result<u64, (u32, u64)>;

impl Process {
    fn set_socket_option(&mut self, rsp: u64, a: [u64; 4]) -> Result<u64, u32> {
        let descriptor = self.socket_of(a[0])?;
        let (level, option) = (a[1] as u32, a[2] as u32);
        let length = self.stack_argument(rsp, 0) as u32 as u64;
        if length > 0 && !self.accessible(a[3], length.min(16), false) {
            return Err(WSAEFAULT);
        }
        // a BOOL may be given as one byte
        let value = match length {
            0 => 0,
            1..=3 => u32::from(self.read_byte(a[3]).map_err(|_| WSAEFAULT)?),
            _ => self.peek32(a[3]),
        };
        match (level, option) {
            (SOL_SOCKET, SO_RCVTIMEO) => {
                let ticks = (u64::from(value) * cpu::TIMER_HZ).div_ceil(1000);
                self.inet_timeout(descriptor, Some(ticks));
            }
            (SOL_SOCKET, SO_REUSEADDR | SO_KEEPALIVE | SO_BROADCAST | SO_LINGER | SO_DONTLINGER) => {}
            (SOL_SOCKET, SO_EXCLUSIVEADDRUSE | SO_SNDBUF | SO_RCVBUF | SO_SNDTIMEO) => {}
            (IPPROTO_TCP, _) | (0, _) => {}
            (IPPROTO_IPV6, IPV6_V6ONLY) => {
                self.inet_v6only(descriptor, Some(value != 0)).ok_or(WSAEINVAL)?;
            }
            _ => return Err(WSAENOPROTOOPT),
        }
        Ok(0)
    }

    fn get_socket_option(&mut self, rsp: u64, a: [u64; 4]) -> Result<u64, u32> {
        let descriptor = self.socket_of(a[0])?;
        let (level, option) = (a[1] as u32, a[2] as u32);
        let room_at = self.stack_argument(rsp, 0);
        let value = match (level, option) {
            (SOL_SOCKET, SO_ERROR) => match self.socket_error(descriptor) {
                0 => 0,
                error => wsa_error(-i64::from(error)),
            },
            (SOL_SOCKET, SO_TYPE) => 1 + u32::from(self.inet_stage(descriptor) == Stage::Datagram),
            (SOL_SOCKET, SO_ACCEPTCONN) => u32::from(self.inet_stage(descriptor) == Stage::Listening),
            (SOL_SOCKET, SO_RCVTIMEO) => (self.inet_timeout(descriptor, None) * 1000 / cpu::TIMER_HZ) as u32,
            (SOL_SOCKET, SO_SNDBUF | SO_RCVBUF) => 64 << 10,
            (SOL_SOCKET, SO_REUSEADDR | SO_KEEPALIVE | SO_BROADCAST | SO_SNDTIMEO) => 0,
            (IPPROTO_TCP, _) => 0,
            (IPPROTO_IPV6, IPV6_V6ONLY) => u32::from(self.inet_v6only(descriptor, None).ok_or(WSAEINVAL)?),
            _ => return Err(WSAENOPROTOOPT),
        };
        if !self.accessible(room_at, 4, true) || (self.peek32(room_at) as i32) < 1 {
            return Err(WSAEFAULT);
        }
        let length = (self.peek32(room_at) as usize).min(4);
        self.copy_out(a[3], &value.to_le_bytes()[..length]).map_err(|_| WSAEFAULT)?;
        self.store_dword(room_at, length as u32);
        Ok(0)
    }

    /// FIONBIO reads a `u_long` at `input`, FIONREAD writes one at `output`.
    fn control(&mut self, descriptor: u64, command: u32, input: u64, output: u64) -> Result<(), u32> {
        match command {
            FIONBIO => {
                if !self.accessible(input, 4, false) {
                    return Err(WSAEFAULT);
                }
                let on = self.peek32(input) != 0;
                if !on && self.winx.wsa.ready.selects(descriptor) {
                    return Err(WSAEINVAL); // WSAEventSelect keeps it non-blocking
                }
                if let Some(file) = self.file(descriptor) {
                    file.set_nonblock(on);
                }
            }
            FIONREAD => {
                let waiting = self.inet_waiting(descriptor) as u32;
                self.copy_out(output, &waiting.to_le_bytes()).map_err(|_| WSAEFAULT)?;
            }
            _ => return Err(WSAEOPNOTSUPP),
        }
        Ok(())
    }

    fn socket_ioctl_call(&mut self, rsp: u64, name: &str, a: [u64; 4]) -> Result<u64, u32> {
        let descriptor = self.socket_of(a[0])?;
        let command = a[1] as u32;
        if name == "ioctlsocket" {
            self.control(descriptor, command, a[2], a[2])?;
            return Ok(0);
        }
        // WSAIoctl(s, code, in, in size, out, out size, &returned, overlapped, routine)
        if Self::is_extension_query(command) {
            return self.extension_pointer(rsp, a);
        }
        let [output, size, returned, overlapped] = [0, 1, 2, 3].map(|i| self.stack_argument(rsp, i));
        if overlapped != 0 || command == FIONREAD && size & 0xFFFF_FFFF < 4 {
            return Err(if overlapped != 0 { WSAEOPNOTSUPP } else { WSAEFAULT });
        }
        self.control(descriptor, command, a[2], output)?;
        self.store_dword(returned, if command == FIONREAD { 4 } else { 0 });
        Ok(0)
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Option<Answer> {
    let result = match name {
        "setsockopt" => p.set_socket_option(rsp, a),
        "getsockopt" => p.get_socket_option(rsp, a),
        "ioctlsocket" | "WSAIoctl" => p.socket_ioctl_call(rsp, name, a),
        _ => return None,
    };
    Some(result.map_err(|e| (e, SOCKET_ERROR)))
}
