//! A fake NTP server for the DerpOS tests, std only. `derptool ntpd <port> <mode> <unix-time>` runs one on
//! 127.0.0.1 (QEMU's user network reaches it as 10.0.2.2); the regress starts its own on free ports.
//! Every answer carries the time `unix` (plus the seconds that passed since the server started), except for
//! the bad modes, which break exactly one rule each so the client's checks can be proven.

use std::net::UdpSocket;
use std::time::Instant;

/// How the server answers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Good,
    /// the originate timestamp is not the client's transmit timestamp (a spoofed answer)
    BadOriginate,
    /// stratum 0 with the kiss code RATE
    Kiss,
    /// a time in 2017
    Past,
    /// leap indicator 3: the server's clock is not synchronized
    Unsynchronized,
    /// stratum 16
    Stratum16,
    /// a time in 2150
    Future,
    /// a too short packet
    Short,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        Some(match s {
            "good" => Mode::Good,
            "badorigin" => Mode::BadOriginate,
            "kiss" => Mode::Kiss,
            "past" => Mode::Past,
            "unsync" => Mode::Unsynchronized,
            "stratum16" => Mode::Stratum16,
            "future" => Mode::Future,
            "short" => Mode::Short,
            _ => return None,
        })
    }
}

const NTP_TO_UNIX: u64 = 2_208_988_800;

fn answer(request: &[u8], mode: Mode, unix: u64, started: Instant) -> Option<Vec<u8>> {
    if request.len() < 48 || request[0] & 7 != 3 {
        return None;
    }
    let mut p = vec![0u8; 48];
    p[0] = 0x24; // leap 0, version 4, mode 4 (server)
    p[1] = 2;
    p[24..32].copy_from_slice(&request[40..48]); // originate = the client's transmit
    let time = match mode {
        Mode::Past => 1_500_000_000,
        Mode::Future => 5_700_000_000, // 2150
        _ => unix + started.elapsed().as_secs(),
    };
    let ntp = time + NTP_TO_UNIX;
    p[40..44].copy_from_slice(&(ntp as u32).to_be_bytes()); // wraps in 2036, as the protocol does
    p[44..48].copy_from_slice(&0x4000_0000u32.to_be_bytes()); // .25 s
    match mode {
        Mode::BadOriginate => p[24] ^= 0x55,
        Mode::Kiss => {
            p[1] = 0;
            p[12..16].copy_from_slice(b"RATE");
        }
        Mode::Unsynchronized => p[0] |= 0xC0,
        Mode::Stratum16 => p[1] = 16,
        Mode::Short => p.truncate(40),
        _ => {}
    }
    Some(p)
}

/// Starts a server thread on a free port of 127.0.0.1; returns the port.
pub fn start(mode: Mode, unix: u64) -> Option<u16> {
    let socket = UdpSocket::bind("127.0.0.1:0").ok()?;
    let port = socket.local_addr().ok()?.port();
    let started = Instant::now();
    std::thread::spawn(move || {
        let mut buf = [0u8; 512];
        while let Ok((n, from)) = socket.recv_from(&mut buf) {
            if let Some(reply) = answer(&buf[..n], mode, unix, started) {
                let _ = socket.send_to(&reply, from);
            }
        }
    });
    Some(port)
}

pub fn run(args: &[String]) -> i32 {
    let parsed = match args {
        [mode, unix] => Mode::parse(mode).zip(unix.parse::<u64>().ok()),
        _ => None,
    };
    let Some((mode, unix)) = parsed else {
        eprintln!("usage: derptool ntpd <good|badorigin|kiss|past|unsync|stratum16|future|short> <unix-time>");
        return 2;
    };
    match start(mode, unix) {
        Some(port) => {
            println!("ntpd: {mode:?} on 127.0.0.1:{port} (UDP)");
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
        None => {
            eprintln!("ntpd: cannot bind a UDP port");
            1
        }
    }
}
