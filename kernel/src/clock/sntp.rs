//! A small SNTP client (RFC 4330): one request over UDP, the answer is checked hard because the network is
//! hostile: mode, version, leap indicator, stratum, the originate timestamp (must be our random nonce, which
//! keeps blind spoofers out), the date range. Pure parsing here; `sync` decides what to do with the result.

use alloc::string::String;
use alloc::vec::Vec;

/// Seconds between 1900-01-01 (NTP) and 1970-01-01 (Unix).
const NTP_TO_UNIX: u64 = 2_208_988_800;
/// The day before this kernel's last commit (`build.rs`) and 2100-01-01 (the RTC covers 2000..2099): no answer
/// outside is believed, so the network cannot turn the clock back behind the build and revive old certificates.
pub const MIN_UNIX: i64 = parse_seconds(env!("DERP_BUILD_UNIX")) - 86_400;
pub const MAX_UNIX: i64 = 4_102_444_800;
const fn parse_seconds(text: &str) -> i64 {
    let (bytes, mut value, mut i) = (text.as_bytes(), 0, 0);
    while i < bytes.len() {
        assert!(bytes[i].is_ascii_digit(), "DERP_BUILD_UNIX is not a number");
        value = value * 10 + (bytes[i] - b'0') as i64;
        i += 1;
    }
    value
}

/// A round trip longer than this is not trusted.
pub const MAX_RTT_MS: i64 = 5000;
/// The servers asked by default, in this order.
pub const DEFAULT_SERVERS: [&str; 4] = ["time.cloudflare.com", "pool.ntp.org", "time.windows.com", "time.google.com"];
pub const MAX_SERVERS: usize = 4;

/// Why an answer was refused. `kiss` is the code of a kiss-o'-death packet (`RATE`, `DENY`, `RSTR`).
#[derive(Debug, PartialEq, Eq)]
pub struct Refused {
    pub reason: &'static str,
    pub kiss: Option<[u8; 4]>,
}

fn bad(reason: &'static str) -> Refused {
    Refused { reason, kiss: None }
}

/// A client request; `nonce` goes into the transmit field and comes back in the answer's originate field.
pub fn request(nonce: u64) -> [u8; 48] {
    let mut packet = [0u8; 48];
    packet[0] = 0x23; // no leap warning, version 4, mode 3 (client)
    packet[40..48].copy_from_slice(&nonce.to_be_bytes());
    packet
}

/// The server's transmit time in Unix milliseconds in an answer to `request(nonce)`.
pub fn parse(answer: &[u8], nonce: u64) -> Result<i64, Refused> {
    let packet = answer.get(..48).ok_or(bad("the answer is too short"))?;
    let (leap, version, mode, stratum) = (packet[0] >> 6, packet[0] >> 3 & 7, packet[0] & 7, packet[1]);
    if mode != 4 || !(3..=4).contains(&version) {
        return Err(bad("not an NTP server answer"));
    }
    if packet[24..32] != nonce.to_be_bytes() {
        return Err(bad("the answer does not belong to our request (originate time differs)"));
    }
    if stratum == 0 {
        let kiss = Some([packet[12], packet[13], packet[14], packet[15]]);
        return Err(Refused { reason: "kiss-o'-death from the server", kiss });
    }
    if leap == 3 || stratum > 15 {
        return Err(bad("the server's clock is not synchronized"));
    }
    let seconds = u32::from_be_bytes([packet[40], packet[41], packet[42], packet[43]]) as u64;
    let fraction = u32::from_be_bytes([packet[44], packet[45], packet[46], packet[47]]) as u64;
    if seconds == 0 {
        return Err(bad("the server sent no time"));
    }
    // NTP era 0 ends in 2036: values below 2^31 are taken as era 1
    let ntp = if seconds < 1 << 31 { seconds + (1 << 32) } else { seconds };
    let unix = i64::try_from(ntp.saturating_sub(NTP_TO_UNIX)).unwrap_or(i64::MAX);
    if !(MIN_UNIX..MAX_UNIX).contains(&unix) {
        return Err(bad("the server's date is not plausible (before this build or after 2099)"));
    }
    Ok(unix * 1000 + ((fraction * 1000) >> 32) as i64)
}

/// Splits `name`, `name:port`, `1.2.3.4`, `1.2.3.4:port`; `None` if it is not a valid server entry.
pub fn split_server(spec: &str) -> Option<(&str, u16)> {
    let (host, port) = match spec.split_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok().filter(|&p| p != 0)?),
        None => (spec, 123),
    };
    let valid = !host.is_empty()
        && spec.len() <= 262
        && host.len() <= 253
        && host.split('.').all(|l| {
            (1..=63).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        });
    valid.then_some((host, port))
}

/// What one successful question brought.
pub struct Sample {
    /// The server's time, Unix milliseconds, at the moment it sent the answer.
    pub unix_ms: i64,
    /// Time between sending and receiving, milliseconds (tick resolution: 10 ms).
    pub rtt_ms: i64,
}

/// Asks `server` (`name[:port]`) for the time, waiting `timeout_ms` for the answer.
pub fn query(server: &str, timeout_ms: u64) -> Result<Sample, Refused> {
    let (host, port) = split_server(server).ok_or(bad("not a valid server name"))?;
    let ip = crate::net::resolve(host).map_err(bad)?;
    let nonce = u64::from_le_bytes(crate::rng::bytes::<8>()) | 1;
    let start = crate::cpu::ticks();
    let answer: Vec<u8> = crate::net::udp_exchange(ip, port, &request(nonce), timeout_ms).map_err(bad)?;
    let rtt_ms = ((crate::cpu::ticks() - start) * 1000 / crate::cpu::TIMER_HZ) as i64;
    if rtt_ms > MAX_RTT_MS {
        return Err(bad("the round trip took too long"));
    }
    Ok(Sample { unix_ms: parse(&answer, nonce)?, rtt_ms })
}

/// A readable text for a refusal.
pub fn describe(r: &Refused) -> String {
    match r.kiss {
        Some(code) => alloc::format!("{} ({})", r.reason, String::from_utf8_lossy(&code)),
        None => String::from(r.reason),
    }
}

/// A valid server packet for the self test.
fn test_answer(nonce: u64, unix: i64, stratum: u8, leap: u8) -> [u8; 48] {
    let mut p = [0u8; 48];
    p[0] = leap << 6 | 4 << 3 | 4;
    p[1] = stratum;
    p[24..32].copy_from_slice(&nonce.to_be_bytes());
    p[40..44].copy_from_slice(&((unix as u64 + NTP_TO_UNIX) as u32).to_be_bytes());
    p[44..48].copy_from_slice(&0x8000_0000u32.to_be_bytes()); // .5 s
    p
}

pub fn selftest() -> bool {
    // random like the real one (a fixed value here is flagged as a hard-coded nonce); odd, so that +2 differs
    let nonce = u64::from_le_bytes(crate::rng::bytes::<8>()) | 1;
    let t = MIN_UNIX + 1_000_000;
    let good = parse(&test_answer(nonce, t, 2, 0), nonce) == Ok(t * 1000 + 500);
    let spoofed = parse(&test_answer(nonce, t, 2, 0), nonce.wrapping_add(2)).is_err();
    let mut kod = test_answer(nonce, t, 0, 0);
    kod[12..16].copy_from_slice(b"RATE");
    let kiss = parse(&kod, nonce).err().and_then(|r| r.kiss) == Some(*b"RATE");
    let rejected = parse(&test_answer(nonce, t, 16, 0), nonce).is_err()
        && parse(&test_answer(nonce, t, 2, 3), nonce).is_err()
        && parse(&test_answer(nonce, MIN_UNIX - 1, 2, 0), nonce).is_err()
        && parse(&test_answer(nonce, 4_200_000_000, 2, 0), nonce).is_err()
        && parse(&test_answer(nonce, t, 2, 0)[..47], nonce).is_err()
        && parse(&request(nonce), nonce).is_err();
    let names = split_server("pool.ntp.org") == Some(("pool.ntp.org", 123))
        && split_server("10.0.2.2:12345") == Some(("10.0.2.2", 12345))
        && [" x", "a b", "", "a:0", "a:70000", "a..b", "a:b:1", "a/b", ".x"].iter().all(|s| split_server(s).is_none());
    good && spoofed && kiss && rejected && names
}
