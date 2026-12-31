//! TCP over IPv4. Connections to 127.0.0.1 stay inside the program; a server for the network needs
//! `run --listen`.

use crate::io::{read, write_all};
use crate::sys::{self, Result, number};

pub const LOCALHOST: [u8; 4] = [127, 0, 0, 1];

/// `struct sockaddr_in`.
#[repr(C)]
struct Address {
    family: u16,
    port: [u8; 2],
    address: [u8; 4],
    zero: [u8; 8],
}

impl Address {
    fn new(address: [u8; 4], port: u16) -> Address {
        Address { family: 2, port: port.to_be_bytes(), address, zero: [0; 8] }
    }

    fn request(&self, socket: u64) -> [u64; 6] {
        [socket, self as *const Address as u64, size_of::<Address>() as u64, 0, 0, 0]
    }
}

/// A connected socket.
pub struct TcpStream(u64);

/// A socket waiting for connections.
pub struct TcpListener(TcpStream);

fn socket() -> Result<TcpStream> {
    sys::check(number::SOCKET, [2, 1, 0, 0, 0, 0]).map(TcpStream)
}

impl TcpStream {
    pub fn connect(address: [u8; 4], port: u16) -> Result<TcpStream> {
        let stream = socket()?;
        sys::check(number::CONNECT, Address::new(address, port).request(stream.0))?;
        Ok(stream)
    }

    /// The number of bytes received, 0 once the other side has closed.
    pub fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
        read(self.0, buffer)
    }

    pub fn write_all(&mut self, data: &[u8]) -> Result<()> {
        write_all(self.0, data)
    }
}

impl Drop for TcpStream {
    fn drop(&mut self) {
        sys::call(number::CLOSE, [self.0, 0, 0, 0, 0, 0]);
    }
}

impl TcpListener {
    pub fn bind(address: [u8; 4], port: u16) -> Result<TcpListener> {
        let stream = socket()?;
        sys::check(number::BIND, Address::new(address, port).request(stream.0))?;
        sys::check(number::LISTEN, [stream.0, 16, 0, 0, 0, 0])?;
        Ok(TcpListener(stream))
    }

    /// Waits for the next connection.
    pub fn accept(&self) -> Result<TcpStream> {
        sys::check(number::ACCEPT, [self.0.0, 0, 0, 0, 0, 0]).map(TcpStream)
    }
}
