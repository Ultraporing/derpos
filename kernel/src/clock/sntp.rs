//! A small SNTP client (RFC 4330): one request over UDP port 123, the answer's transmit time is taken.
//! No filtering of network delay (error of a fraction of a second is fine for a wall clock).

use alloc::string::String;
use alloc::vec::Vec;

/// Seconds between 1900-01-01 (NTP) and 1970-01-01 (Unix).
const NTP_TO_UNIX: u64 = 2_208_988_800;
pub const DEFAULT_SERVER: &str = "pool.ntp.org";

/// A client request; `nonce` goes into the transmit field and comes back in the answer's originate field.
pub fn request(nonce: u64) -> [u8; 48] {
    let mut packet = [0u8; 48];
    packet[0] = 0x23; // no leap warning, version 4, mode 3 (client)
    packet[40..48].copy_from_slice(&nonce.to_be_bytes());
    packet
}

/// The time (Unix seconds) in a server answer to `request(nonce)`, `None` if it is not a good answer.
pub fn parse(answer: &[u8], nonce: u64) -> Option<i64> {
    let packet = answer.get(..48)?;
    let (leap, mode, stratum) = (packet[0] >> 6, packet[0] & 7, packet[1]);
    if mode != 4 || leap == 3 || stratum == 0 || stratum > 15 || packet[24..32] != nonce.to_be_bytes() {
        return None; // not a server answer, clock unsynchronized, kiss-of-death, or not for our request
    }
    let seconds = u32::from_be_bytes([packet[40], packet[41], packet[42], packet[43]]) as u64;
    // NTP era 0 ends in 2036: values below 2^31 are taken as era 1
    let ntp = if seconds < 1 << 31 { seconds + (1 << 32) } else { seconds };
    let unix = i64::try_from(ntp.checked_sub(NTP_TO_UNIX)?).ok()?;
    (unix > 1_577_836_800).then_some(unix) // refuse anything before 2020
}

/// Asks `server` (a name or an address) for the time.
pub fn query(server: &str) -> Result<i64, String> {
    let ip = crate::net::resolve(server).map_err(String::from)?;
    let nonce = (crate::cpu::ticks() << 32) ^ crate::cpu::rdtsc() | 1;
    let answer: Vec<u8> = crate::net::udp_exchange(ip, 123, &request(nonce), 3000).map_err(String::from)?;
    parse(&answer, nonce).ok_or_else(|| String::from("the server's answer is not usable"))
}
