//! What programs of a distribution expect, checked from inside (`linux hello distro`): environment, pseudo devices,
//! /proc/self, a temporary folder, a socket pair, a deep stack, a child that writes where it is told and a Windows
//! program that must not start.

use std::io::{Read, Seek, Write};
use std::os::unix::net::UnixStream;

fn deep(n: u32) -> u32 {
    let frame = std::hint::black_box([n as u8; 4096]);
    if n == 0 { frame[1] as u32 } else { deep(n - 1) + std::hint::black_box(1) }
}

fn check(name: &str, ok: std::io::Result<bool>) {
    match ok {
        Ok(true) => println!("{name} ok"),
        Ok(false) => println!("{name} wrong"),
        Err(e) => println!("{name} failed: {e}"),
    }
}

pub fn run() {
    let path = std::env::var("PATH").unwrap_or_default();
    check("env", Ok(path.contains("/usr/bin") && std::env::var("HOME").is_ok_and(|h| h == "/root")));
    check("devices", devices());
    check("proc", proc_self());
    check("tmp", temporary());
    check("socketpair", socket_pair());
    check("stack", Ok(deep(600) == 600)); // 2.4 MiB
    check("child", child());
    // `linux` puts a Windows program at /usr/bin/win: execve refuses it
    check("windows", Ok(std::process::Command::new("/usr/bin/win").status().is_err()));
}

fn devices() -> std::io::Result<bool> {
    std::fs::OpenOptions::new().write(true).open("/dev/null")?.write_all(b"gone")?;
    let mut zeros = [1u8; 16];
    std::fs::File::open("/dev/zero")?.read_exact(&mut zeros)?;
    Ok(zeros == [0; 16])
}

fn proc_self() -> std::io::Result<bool> {
    let line = std::fs::read("/proc/self/cmdline")?;
    Ok(line.split(|&b| b == 0).any(|word| word == b"distro"))
}

fn temporary() -> std::io::Result<bool> {
    std::fs::create_dir("/tmp/d")?;
    let mut file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open("/tmp/d/f")?;
    std::fs::remove_file("/tmp/d/f")?; // the open file stays usable
    file.write_all(b"kept")?;
    file.rewind()?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    std::fs::remove_dir("/tmp/d")?;
    Ok(text == "kept")
}

fn socket_pair() -> std::io::Result<bool> {
    let (mut one, mut two) = UnixStream::pair()?;
    one.write_all(b"ping")?;
    let mut got = [0u8; 4];
    two.read_exact(&mut got)?;
    Ok(&got == b"ping")
}

fn child() -> std::io::Result<bool> {
    let out = std::fs::File::create("/tmp/out")?;
    let status = std::process::Command::new("/usr/bin/hello").args(["size", "/etc/os-release"]).stdout(out).status()?;
    Ok(status.success() && std::fs::read_to_string("/tmp/out")?.contains("bytes"))
}
