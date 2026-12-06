//! A few synthetic files under `/proc` for Linux programs (busybox `free`, `uptime`,
//! `uname -a` details, `cat /proc/cpuinfo`). They are made when a program opens them.

use crate::{cpu, mem, task};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const FILES: [&str; 5] = ["cpuinfo", "meminfo", "mounts", "uptime", "version"];

/// The content of a file under /proc, if there is one.
pub fn file(path: &str) -> Option<Vec<u8>> {
    let name = path.strip_prefix("/proc/")?;
    let text: String = match name {
        "meminfo" => {
            let (free, total) = mem::stats();
            let (free, total) = ((free >> 10) as u64, (total >> 10) as u64);
            format!(
                "MemTotal:       {total:>8} kB\nMemFree:        {free:>8} kB\nMemAvailable:   {free:>8} kB\nBuffers:        {:>8} kB\nCached:         {:>8} kB\nSwapCached:            0 kB\nSwapTotal:             0 kB\nSwapFree:              0 kB\nShmem:                 0 kB\n",
                0, 0
            )
        }
        "uptime" => {
            let ticks = cpu::ticks();
            let (s, cs) = (ticks / cpu::TIMER_HZ, ticks % cpu::TIMER_HZ * 100 / cpu::TIMER_HZ);
            format!("{s}.{cs:02} {s}.{cs:02}\n")
        }
        "version" => String::from("Linux version 5.10.0-derpos (DerpOS) #1 SMP\n"),
        "mounts" => String::from("rootfs / rootfs rw 0 0\n"),
        "cpuinfo" => {
            let mut out = String::new();
            for n in 0..task::cpus().len() {
                out += &format!("processor\t: {n}\nvendor_id\t: DerpOS\nmodel name\t: x86-64 processor\n\n");
            }
            out
        }
        _ => return None,
    };
    Some(text.into_bytes())
}

/// The entries of /proc: name, kind byte ('d' or 'f'), size.
pub fn list(path: &str) -> Option<Vec<(String, u8, u64)>> {
    (path == "/proc").then(|| FILES.iter().map(|n| (String::from(*n), b'f', 0)).collect())
}
