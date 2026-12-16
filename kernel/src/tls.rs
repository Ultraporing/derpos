//! A TLS 1.3 client (RFC 8446) over the one TCP connection of `net`.
//!
//! One cipher suite (TLS_CHACHA20_POLY1305_SHA256), one key exchange (X25519),
//! signatures by ECDSA P-256/P-384 and RSA-PSS. The certificate chain of the
//! server is checked against the built-in roots and the ones added with
//! `trust`, and the name must match. No session resumption, no client
//! certificates, no 0-RTT. After a KeyUpdate request the keys are renewed.

mod handshake;
mod roots;

use crate::cpu::Deadline;
use crate::crypto::chacha20poly1305::{open, seal};
use crate::crypto::hkdf::expand_label;
use crate::{clock, net, rng};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use handshake::{handshake, handshake_header};
pub use roots::{root_count, trust};

/// For `selftest`: the order and size of the handshake messages.
pub fn selftest() -> bool {
    handshake::selftest()
}

/// The shortest time one `receive` waits in all: a record of 16 KiB over a slow link, and a pause of the server.
const RECEIVE_MS: u64 = 30_000;

type Result<T> = core::result::Result<T, String>;

/// The built-in roots (`derptool make-roots`): each a 4 byte big endian length and the DER.
static BUILT_IN: &[u8] = include_bytes!("roots.bin");

struct Keys {
    key: [u8; 32],
    iv: [u8; 12],
    seq: u64,
}

impl Keys {
    fn from_secret(secret: &[u8]) -> Keys {
        Keys {
            key: expand_label(secret, "key", &[], 32).try_into().unwrap(),
            iv: expand_label(secret, "iv", &[], 12).try_into().unwrap(),
            seq: 0,
        }
    }

    fn nonce(&self) -> [u8; 12] {
        let mut nonce = self.iv;
        for i in 0..8 {
            nonce[11 - i] ^= (self.seq >> (8 * i)) as u8;
        }
        nonce
    }

    /// One encrypted record: header, then the data and its real type, then the tag.
    fn encrypt(&mut self, content_type: u8, data: &[u8]) -> Vec<u8> {
        let mut inner = data.to_vec();
        inner.push(content_type);
        let length = (inner.len() + 16) as u16;
        let header = [23, 3, 3, (length >> 8) as u8, length as u8];
        let tag = seal(&self.key, &self.nonce(), &header, &mut inner);
        self.seq += 1;
        let mut record = header.to_vec();
        record.extend_from_slice(&inner);
        record.extend_from_slice(&tag);
        record
    }

    fn decrypt(&mut self, header: &[u8], body: &[u8]) -> Result<(u8, Vec<u8>)> {
        if body.len() < 17 {
            return Err("a record is too short".into());
        }
        let (cipher, tag) = body.split_at(body.len() - 16);
        let mut plain = cipher.to_vec();
        if !open(&self.key, &self.nonce(), header, &mut plain, tag.try_into().unwrap()) {
            return Err("a record failed the integrity check".into());
        }
        self.seq += 1;
        let end = plain.iter().rposition(|&b| b != 0).ok_or("an empty record")?;
        let content_type = plain[end];
        plain.truncate(end);
        Ok((content_type, plain))
    }
}

pub struct Session {
    socket: net::Socket,
    send: Keys,
    receive: Keys,
    send_secret: Vec<u8>,
    receive_secret: Vec<u8>,
    inbuf: Vec<u8>,
    plain: Vec<u8>,
    closed: bool,
}

/// Bytes of a message list: reads big endian numbers and length prefixed parts.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.0.len() < n {
            return Err("a message is too short".into());
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }
    fn number(&mut self, n: usize) -> Result<usize> {
        Ok(self.take(n)?.iter().fold(0usize, |v, &b| v << 8 | b as usize))
    }
    fn part(&mut self, length_bytes: usize) -> Result<&'a [u8]> {
        let n = self.number(length_bytes)?;
        self.take(n)
    }
}

/// One record. `end` bounds all records of one handshake or `receive` together: a server must not keep the caller by
/// trickling bytes or by sending records that carry nothing (change cipher spec, tickets, empty data).
fn read_record(socket: net::Socket, inbuf: &mut Vec<u8>, end: &Deadline) -> Result<(Vec<u8>, Vec<u8>)> {
    loop {
        if end.expired() {
            return Err("the server takes too long".into());
        }
        if inbuf.len() >= 5 {
            let length = (inbuf[3] as usize) << 8 | inbuf[4] as usize;
            if length > 16384 + 256 {
                return Err("a record is too long".into());
            }
            if inbuf.len() >= 5 + length {
                let record: Vec<u8> = inbuf.drain(..5 + length).collect();
                return Ok((record[..5].to_vec(), record[5..].to_vec()));
            }
        }
        match net::tcp_receive(socket, 10_000) {
            Ok(Some(data)) => inbuf.extend_from_slice(&data),
            Ok(None) => return Err("the server closed the connection".into()),
            Err(e) => return Err(format!("no answer: {e}")),
        }
    }
}

fn alert_text(body: &[u8]) -> String {
    format!("TLS alert {}", body.get(1).copied().unwrap_or(0))
}

/// Connects to `address:port` (the TCP connection is opened here) and does the
/// handshake for `host`, whose certificate must be valid.
pub fn connect(host: &str, address: net::Ip, port: u16) -> Result<Session> {
    if !rng::hardware() {
        return Err("this CPU has no hardware random number generator, so keys would be guessable".into());
    }
    let now = clock::unix_time();
    if now == 0 {
        return Err("the clock does not work, so certificates cannot be checked".into());
    }
    // a clock set back (or an empty battery) must not make certificates valid again that ran out before this build
    let now = now.max(clock::sntp::MIN_UNIX as u64);
    let socket = net::tcp_connect(address, port).map_err(String::from)?;
    let result = handshake(socket, host, now);
    if result.is_err() {
        net::tcp_close(socket);
    }
    result
}

impl Session {
    pub fn send(&mut self, data: &[u8]) -> Result<()> {
        for chunk in data.chunks(8192) {
            let record = self.send.encrypt(23, chunk);
            net::tcp_send(self.socket, &record).map_err(String::from)?;
        }
        Ok(())
    }

    /// Data from the server: Ok(Some) with bytes, Ok(None) when it has ended the
    /// stream with `close_notify`, Err after `ms` without anything or on an error. A connection that just ends is
    /// an error: anyone on the way can cut it, and what has arrived would pass for all of it.
    pub fn receive(&mut self, ms: u64) -> Result<Option<Vec<u8>>> {
        let end = Deadline::after_ms(ms.max(RECEIVE_MS));
        loop {
            if !self.plain.is_empty() {
                return Ok(Some(core::mem::take(&mut self.plain)));
            }
            if self.closed {
                return Ok(None);
            }
            let (header, body) = match read_record(self.socket, &mut self.inbuf, &end) {
                Ok(r) => r,
                Err(e) if e == "the server closed the connection" => {
                    return Err("the connection ended without close_notify, the data may be cut off".into());
                }
                Err(e) => return Err(e),
            };
            match header[0] {
                23 => match self.receive.decrypt(&header, &body)? {
                    (23, data) => self.plain.extend_from_slice(&data),
                    (22, data) => self.post_handshake(&data)?,
                    (21, data) => {
                        if data.get(1) == Some(&0) {
                            self.closed = true; // close_notify
                        } else {
                            return Err(alert_text(&data));
                        }
                    }
                    _ => return Err("unexpected record type".into()),
                },
                21 => return Err(alert_text(&body)),
                _ => return Err("unexpected record".into()),
            }
        }
    }

    fn post_handshake(&mut self, data: &[u8]) -> Result<()> {
        let mut pending = data.to_vec();
        while pending.len() >= 4 {
            let length = (pending[1] as usize) << 16 | (pending[2] as usize) << 8 | pending[3] as usize;
            if pending.len() < 4 + length {
                return Err("a split message after the handshake".into());
            }
            let message: Vec<u8> = pending.drain(..4 + length).collect();
            if message[0] == 24 {
                // KeyUpdate: new receive keys, and ours too if asked. It ends its record (the keys change there).
                if message.len() != 5 || message[4] > 1 || !pending.is_empty() {
                    return Err("a damaged key update".into());
                }
                self.receive_secret = expand_label(&self.receive_secret, "traffic upd", &[], 32);
                self.receive = Keys::from_secret(&self.receive_secret);
                if message.get(4) == Some(&1) {
                    let update = self.send.encrypt(22, &handshake_header(24, &[0]));
                    net::tcp_send(self.socket, &update).map_err(String::from)?;
                    self.send_secret = expand_label(&self.send_secret, "traffic upd", &[], 32);
                    self.send = Keys::from_secret(&self.send_secret);
                }
            } // tickets and the rest are ignored
        }
        Ok(())
    }

    pub fn close(mut self) {
        let alert = self.send.encrypt(21, &[1, 0]);
        let _ = net::tcp_send(self.socket, &alert);
        net::tcp_close(self.socket);
    }
}
