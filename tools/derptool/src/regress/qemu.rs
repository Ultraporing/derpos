//! qemu

use super::*;

/// More output than any step makes.
const FLOOD: usize = 4 << 20;

pub struct Conn {
    pub stream: TcpStream,
    pub log: Vec<u8>,
    pub closed: bool,
    /// end of the last prompt found in the log
    pub after: usize,
}

pub fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

impl Conn {
    pub fn fill(&mut self, buf: &mut [u8]) {
        match self.stream.read(buf) {
            Ok(0) => self.closed = true, // the peer closed: QEMU is gone
            Ok(n) => self.log.extend_from_slice(&buf[..n]),
            Err(_) => {}
        }
    }

    /// Reads until `mark` shows up in the new output (or the time is up, or the connection is closed).
    pub fn until(&mut self, mark: &[u8], seconds: f64) -> String {
        let start = self.log.len();
        self.wait_from(start, None, mark, seconds)
    }

    /// Like `until`, but the mark only counts after the first appearance of `echo` (the typed command line comes back
    /// first; a prompt still in flight from the command before cannot end the wait too early).
    pub fn wait_from(&mut self, start: usize, echo: Option<&[u8]>, mark: &[u8], seconds: f64) -> String {
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        let mut buf = vec![0u8; 65536];
        while Instant::now() < end && !self.closed {
            self.fill(&mut buf);
            if self.found(start, echo, mark) {
                break;
            }
            if self.log.len() - start > FLOOD {
                break; // a kernel that prints without end: searching that would take for ever
            }
        }
        String::from_utf8_lossy(&self.log[start..]).replace('\r', "")
    }

    pub fn found(&mut self, start: usize, echo: Option<&[u8]>, mark: &[u8]) -> bool {
        let t = &self.log[start..];
        let from = match echo {
            Some(e) => find_sub(t, e).map(|p| p + e.len()),
            None => Some(0),
        };
        if let Some(f) = from {
            if let Some(p) = find_sub(&t[f..], mark) {
                self.after = start + f + p + mark.len();
                return true;
            }
        }
        false
    }
}

/// A QEMU child that is killed when the guard goes away (also when a group thread unwinds).
pub struct Qemu(pub std::process::Child);

impl Drop for Qemu {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
