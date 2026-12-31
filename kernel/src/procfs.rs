//! A few synthetic files under `/proc` for Linux programs (busybox `free`, `uptime`, `ps`,
//! `uname -a` details, `cat /proc/cpuinfo`). They are made when a program opens them. The process folders are made by
//! process/procdir.rs.

use crate::{cpu, mem, power, task};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const FILES: [&str; 8] = ["cpuinfo", "loadavg", "meminfo", "mounts", "stat", "uptime", "version", "filesystems"];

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
        // no load is measured; CPU times are not accounted
        "loadavg" => String::from("0.00 0.00 0.00 1/1 1\n"),
        "stat" => {
            format!("cpu  0 0 0 0 0 0 0 0 0 0\nbtime {}\n", crate::clock::unix_time() - cpu::ticks() / cpu::TIMER_HZ)
        }
        "filesystems" => String::from("\text4\n\tvfat\n\tbtrfs\n\txfs\nnodev\ttmpfs\nnodev\tproc\n"),
        "cpuinfo" => {
            let mut out = String::new();
            for n in 0..task::cpus().len() {
                let flags = cpu::flags::linux_flags();
                let khz = power::processor(n).map_or(0, |p| p.khz);
                let khz = if khz == 0 { cpu::tsc_per_second() / 1000 } else { u64::from(khz) };
                out += &format!("processor\t: {n}\nvendor_id\t: DerpOS\nmodel name\t: x86-64 processor\n");
                out += &format!("cpu MHz\t\t: {}.{:03}\n", khz / 1000, khz % 1000);
                out += &format!("flags\t\t: {flags}\n\n");
            }
            out
        }
        _ => return None,
    };
    Some(text.into_bytes())
}
