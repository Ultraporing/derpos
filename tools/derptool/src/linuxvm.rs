//! Port of tools/linuxvm.py: runs shell commands in a small real Linux (Alpine) under QEMU (by default software
//! emulation, TCG), to make test images with the real tools and to check what DerpOS wrote.
//!
//!     derptool linuxvm [--disk image] [--xfer image] [--pkg e2fsprogs,sfdisk] [--mem N] [--smp N]
//!                      [--machine q35] [--timeout seconds] [--qemu ARG]... 'command' ['command' ...]
//!
//! `--xfer` is a second raw image (/dev/vda) to carry files in and out, e.g. a tar archive. env QEMU_ACCEL
//! selects an accelerator (default: software emulation). `--machine q35` gives the disk the same AHCI controller
//! as the DerpOS VM, for comparisons between the two. `--qemu` passes an argument on to QEMU (repeatable), e.g. a
//! GPU with `-display egl-headless`.
//!
//! The disk image (raw, IDE or with q35 AHCI, /dev/sda in the VM) is changed in place. Each command's output is
//! printed; the exit code of the last failing command is the exit code of this tool (1 on VM errors).
//!
//! Files come from the cache dir <project>/.scratch/linux (override: env LINUXVM_CACHE): alpine-virt.iso,
//! vmlinuz-virt and initramfs-virt. std has no TLS, so there is no downloader: when the ISO is missing a message
//! says what to download. vmlinuz-virt/initramfs-virt (boot/ in the ISO) are NOT extracted here; they must be
//! in the cache already. If env LINUXVM_SHA256 is set, the ISO is verified against it (own SHA-256 below).
//! The VM talks over a TCP serial port; each command is followed by the marker `__E""ND__$?`.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const BASE: &str = "https://dl-cdn.alpinelinux.org/alpine/latest-stable/releases/x86_64/";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn sha256(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
        0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
        0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
        0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
        0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
        0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] =
        [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut block = |chunk: &[u8]| {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    };
    let mut chunks = data.chunks_exact(64);
    for c in &mut chunks {
        block(c);
    }
    let mut tail = chunks.remainder().to_vec();
    tail.push(0x80);
    while tail.len() % 64 != 56 {
        tail.push(0);
    }
    tail.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for c in tail.chunks_exact(64) {
        block(c);
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

fn qemu_exe() -> String {
    if let Ok(q) = std::env::var("QEMU") {
        return q;
    }
    if cfg!(windows) {
        let dir = std::env::var("QEMU_DIR").unwrap_or_else(|_| r"F:\qemu".into());
        Path::new(&dir).join("qemu-system-x86_64.exe").to_string_lossy().into_owned()
    } else {
        match std::env::var("QEMU_DIR") {
            Ok(d) if !d.is_empty() => Path::new(&d).join("qemu-system-x86_64").to_string_lossy().into_owned(),
            _ => "qemu-system-x86_64".into(),
        }
    }
}

struct Guest {
    child: Child,
    sock: TcpStream,
    log: Vec<u8>,
}

impl Drop for Guest {
    fn drop(&mut self) {
        // kills exactly the QEMU we started
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Finds `__END__<digits>\n` (CR optional); returns (start, code).
fn find_end(t: &[u8]) -> Option<(usize, i32)> {
    let m = b"__END__";
    let mut i = 0;
    while i + m.len() < t.len() {
        if &t[i..i + m.len()] == m {
            let d = i + m.len();
            let mut j = d;
            while j < t.len() && t[j].is_ascii_digit() {
                j += 1;
            }
            if j > d {
                let mut k = j;
                if k < t.len() && t[k] == b'\r' {
                    k += 1;
                }
                if k < t.len() && t[k] == b'\n' {
                    let code = std::str::from_utf8(&t[d..j]).ok()?.parse().unwrap_or(1);
                    return Some((i, code));
                }
            }
        }
        i += 1;
    }
    None
}

impl Guest {
    /// Reads until done(new output) is true; returns the new output.
    fn wait_for(&mut self, done: &dyn Fn(&[u8]) -> bool, seconds: u64, what: &str) -> Result<Vec<u8>, String> {
        let start = self.log.len();
        let end = Instant::now() + Duration::from_secs(seconds);
        let mut buf = [0u8; 65536];
        while Instant::now() < end {
            match self.sock.read(&mut buf) {
                Ok(0) => return Err(format!("connection closed while waiting for {what}")),
                Ok(n) => self.log.extend_from_slice(&buf[..n]),
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                Err(e) => return Err(format!("serial error: {e}")),
            }
            if done(&self.log[start..]) {
                return Ok(self.log[start..].to_vec());
            }
        }
        let tail = &self.log[self.log.len().saturating_sub(800)..];
        Err(format!("timeout waiting for {what}; last output:\n{}", String::from_utf8_lossy(tail)))
    }

    /// Runs one line in the guest, prints its output; returns the exit status of the line.
    fn run(&mut self, line: &str, seconds: u64) -> Result<i32, String> {
        // the quotes inside the marker keep the echoed command line from matching it
        let _ = self.sock.write_all(format!("{line}; echo __E\"\"ND__$?\n").as_bytes());
        let text = self.wait_for(&|t| find_end(t).is_some(), seconds, &format!("{line:?}"))?;
        let (s, code) = find_end(&text).unwrap();
        let out = String::from_utf8_lossy(&text[..s]).replace('\r', "");
        let shown: Vec<&str> = out.lines().filter(|l| l.trim() != line.trim()).collect();
        println!("{}", shown.join("\n"));
        Ok(code)
    }
}

struct Options {
    disk: Option<String>,
    xfer: Option<String>,
    pkgs: String,
    mem: String,
    smp: String,
    machine: Option<String>,
    /// Seconds one command may take.
    timeout: u64,
    /// Further arguments for QEMU.
    qemu: Vec<String>,
}

/// Where the Alpine files are: <project>/.scratch/linux, or env LINUXVM_CACHE.
pub fn cache_dir() -> PathBuf {
    match std::env::var("LINUXVM_CACHE") {
        Ok(c) if !c.is_empty() => PathBuf::from(c),
        _ => root().join(".scratch").join("linux"),
    }
}

fn vm_session(options: &Options, commands: &[String], cache: &Path) -> Result<i32, String> {
    let Options { disk, xfer, pkgs, mem, smp, machine, timeout, qemu } = options;
    let iso = cache.join("alpine-virt.iso");
    let kernel = cache.join("vmlinuz-virt");
    let initrd = cache.join("initramfs-virt");
    if !iso.exists() {
        return Err(format!(
            "{} is missing. std has no TLS, so download it yourself: take the file alpine-virt-<version>-x86_64.iso \
             from {BASE} (latest-releases.yaml there lists the exact name and its sha256), save it under that path, \
             and optionally verify it with LINUXVM_SHA256=<sha256> in the environment.",
            iso.display()
        ));
    }
    if !kernel.exists() || !initrd.exists() {
        return Err(format!(
            "vmlinuz-virt / initramfs-virt are missing in {}. Extract boot/vmlinuz-virt and boot/initramfs-virt from the ISO there (e.g. 7z e -o<cache> alpine-virt.iso boot/vmlinuz-virt boot/initramfs-virt).",
            cache.display()
        ));
    }
    if let Ok(want) = std::env::var("LINUXVM_SHA256") {
        let data = fs::read(&iso).map_err(|e| format!("cannot read the ISO: {e}"))?;
        if sha256(&data) != want.trim().to_lowercase() {
            return Err("checksum of the Alpine ISO does not match".into());
        }
    }
    let port = {
        let l = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        l.local_addr().map_err(|e| e.to_string())?.port()
    };
    let abs = |p: &Path| std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut cmd = Command::new(qemu_exe());
    super::driver::no_window(&mut cmd);
    if let Ok(accel) = std::env::var("QEMU_ACCEL") {
        cmd.args(["-accel", &accel]);
    }
    if let Some(m) = machine {
        cmd.args(["-machine", m]);
    }
    if !qemu.iter().any(|a| a == "-display") {
        cmd.args(["-display", "none"]);
    }
    cmd.args(qemu);
    cmd.args(["-m", mem, "-smp", smp, "-serial"])
        .arg(format!("tcp:127.0.0.1:{port},server=on,wait=off"))
        .args(["-nic", "user,model=e1000", "-cdrom"])
        .arg(abs(&iso))
        .arg("-kernel")
        .arg(abs(&kernel))
        .arg("-initrd")
        .arg(abs(&initrd))
        .args([
            "-append",
            "console=ttyS0 modules=loop,squashfs,sd-mod,sr_mod,cdrom,isofs,ata_piix,ahci,e1000,virtio_pci,virtio_blk quiet",
        ]);
    if let Some(x) = xfer {
        cmd.arg("-drive")
            .arg(format!("format=raw,file={},if=none,id=x", abs(Path::new(x)).display()))
            .args(["-device", "virtio-blk-pci,drive=x"]);
    }
    if let Some(d) = disk {
        cmd.arg("-drive")
            .arg(format!("format=raw,file={},if=none,id=t", abs(Path::new(d)).display()))
            .args(["-device", "ide-hd,drive=t,bus=ide.1"]);
    }
    let tmp = root().join(".scratch").join("tmp");
    let _ = fs::create_dir_all(&tmp);
    cmd.env("TEMP", &tmp).env("TMP", &tmp).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|e| format!("cannot start QEMU: {e}"))?;
    let mut sock = None;
    for _ in 0..60 {
        sleep(Duration::from_millis(250));
        if let Ok(s) = TcpStream::connect(("127.0.0.1", port)) {
            sock = Some(s);
            break;
        }
    }
    let Some(sock) = sock else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("cannot connect to QEMU".into());
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
    let mut g = Guest { child, sock, log: Vec::new() };

    g.wait_for(&|t| t.windows(6).any(|w| w == b"login:"), 600, "the login prompt")?;
    let _ = g.sock.write_all(b"root\n");
    g.wait_for(&|t| t.windows(2).any(|w| w == b"# "), 60, "the shell")?;

    let mut code = 0;
    let mut lines: Vec<String> = vec![
        "ip link set eth0 up; udhcpc -i eth0 -q -n >/dev/null 2>&1; echo net=$?".into(),
        format!(
            "echo https://dl-cdn.alpinelinux.org/alpine/latest-stable/main > /etc/apk/repositories; echo https://dl-cdn.alpinelinux.org/alpine/latest-stable/community >> /etc/apk/repositories; apk add -q {} 2>&1 | tail -3",
            pkgs.split(',').collect::<Vec<_>>().join(" ")
        ),
    ];
    lines.extend(commands.iter().cloned());
    for line in &lines {
        let c = g.run(line, *timeout)?;
        if c != 0 {
            code = c;
        }
    }
    let _ = g.sock.write_all(b"poweroff\n");
    Ok(code)
}

pub fn run(args: &[String]) -> i32 {
    let mut options = Options {
        disk: None,
        xfer: None,
        pkgs: "e2fsprogs".into(),
        mem: "1024".into(),
        smp: "2".into(),
        machine: None,
        timeout: 900,
        qemu: Vec::new(),
    };
    let mut commands: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        i += 1;
        if let Some(rest) = a.strip_prefix("--") {
            let (n, inline) = match rest.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (rest, None),
            };
            if !matches!(n, "disk" | "xfer" | "pkg" | "mem" | "smp" | "machine" | "timeout" | "qemu") {
                eprintln!("linuxvm: unknown option --{n}");
                return 2;
            }
            let v = match inline {
                Some(v) => v,
                None if i < args.len() => {
                    i += 1;
                    args[i - 1].clone()
                }
                None => {
                    eprintln!("linuxvm: --{n} needs a value");
                    return 2;
                }
            };
            match n {
                "disk" => options.disk = Some(v),
                "xfer" => options.xfer = Some(v),
                "pkg" => options.pkgs = v,
                "mem" => options.mem = v,
                "smp" => options.smp = v,
                "machine" => options.machine = Some(v),
                "qemu" => options.qemu.push(v),
                _ => match v.parse() {
                    Ok(seconds) => options.timeout = seconds,
                    Err(_) => {
                        eprintln!("linuxvm: --timeout needs a number");
                        return 2;
                    }
                },
            }
        } else {
            commands.push(a.clone());
        }
    }
    if commands.is_empty() {
        eprintln!(
            "usage: derptool linuxvm [--disk image] [--xfer image] [--pkg a,b] [--mem N] [--smp N] [--machine q35] [--timeout s] [--qemu ARG] 'command' ..."
        );
        return 2;
    }
    let cache = cache_dir();
    match vm_session(&options, &commands, &cache) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}
