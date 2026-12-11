//! Port of .claude/skills/run-derpos/driver.py: boots DerpOS headless in QEMU and drives it
//! (serial commands, keys, mouse, screenshots). std only.
//!
//! CLI: `derptool drive --work <dir> [options] step [step ...]`
//!   options: --shots <dir> --efi <file> --disk <img> --smp N --mem MiB --cpu <model> --sound <wav | none (duplex codec, silence)>
//!            --gdb <port> --nvme4k --net --boot-disk (start from the --disk image, not the esp folder) --nic <model> --gpu <display device> --pointer <usb device> --port <serial port; monitor = port+1; default free pair>
//!   steps:   cmd:<line> type:<line> expect:<text> shot:<name> move:<x>,<y> click rclick down up wheel:<n> key:<name> wait:<seconds>
//!            screen:<name>:<W>x<H>:<RRGGBB>[:<min>] (a screenshot of that size showing that color, see shotcheck.rs)
//!            mon:<QEMU monitor command> (e.g. `mon:device_add usb-kbd,bus=pointers.0,id=k`; `--pointer none`: only the controller;
//!            the reply of an `info` command is printed on stderr)
//! DERP_NO_PS2=1 starts the machine without a PS/2 controller (keys then only reach USB keyboards).
//! Paths: QEMU, OVMF_CODE, OVMF_VARS environment variables; QEMU_DIR overrides the directory of the
//! defaults (F:\qemu on Windows). Exit code 0 only if all steps worked and the kernel did not panic.
//! QEMU gets TEMP/TMP = <project>/.scratch/tmp.
//!
//! Library API (for regress/fuzz ports), all in this module:
//!   `VmConfig::new(work)`               configuration with the defaults of the CLI (set fields afterwards)
//!   `Vm::start(&VmConfig) -> Result<Vm>` prepares the work dir, launches QEMU, connects serial + monitor,
//!                                        waits (120 s) for the first "derp> " prompt
//!   `Vm::launch(&VmConfig)`              same without waiting for the prompt
//!   `vm.cmd(line) -> Result<String>`     types a line, waits for the next prompt, returns the output
//!                                        (CRs removed) produced since the line was sent
//!   `vm.type_line(line)`                 types a line without waiting (1.5 s pause)
//!   `vm.until(mark, secs) -> bool`       reads serial until `mark` shows up in new output
//!   `vm.monitor(command, wait_secs)`     sends a QEMU monitor command, drains the reply
//!   `vm.monitor_output(command, secs)`   same, but returns the reply text
//!   `vm.screenshot(name) -> Result<(w,h,path)>` screendump -> PNG in the shots dir (`screenshot_rgb`: with pixels)
//!   `vm.key(name)`, `vm.click()`, `vm.button(down)`, `vm.move_mouse(x, y)`
//!   `vm.log_text() -> String`            whole serial log so far (CRs removed)
//!   `vm.kill()`                          kills exactly the QEMU child we started (also done on Drop)
//! Also `write_png(path, w, h, rgb)`, `encode_png` and `read_ppm(bytes)`.
#![allow(dead_code)]

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread::sleep;
use std::time::{Duration, Instant};

pub type Res<T> = Result<T, String>;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn abs(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

fn env_or(name: &str, default: String) -> String {
    std::env::var(name).unwrap_or(default)
}

fn qemu_paths() -> (String, String, String) {
    if cfg!(windows) {
        let dir = env_or("QEMU_DIR", r"F:\qemu".into());
        let j = |rel: &str| Path::new(&dir).join(rel).to_string_lossy().into_owned();
        (
            env_or("QEMU", j("qemu-system-x86_64.exe")),
            env_or("OVMF_CODE", j(r"share\edk2-x86_64-code.fd")),
            env_or("OVMF_VARS", j(r"share\edk2-i386-vars.fd")),
        )
    } else {
        let q = match std::env::var("QEMU_DIR") {
            Ok(d) if !d.is_empty() => Path::new(&d).join("qemu-system-x86_64").to_string_lossy().into_owned(),
            _ => "qemu-system-x86_64".to_string(),
        };
        (
            env_or("QEMU", q),
            env_or("OVMF_CODE", "/usr/share/OVMF/OVMF_CODE_4M.fd".into()),
            env_or("OVMF_VARS", "/usr/share/OVMF/OVMF_VARS_4M.fd".into()),
        )
    }
}

#[derive(Clone, Debug)]
pub struct VmConfig {
    pub work: PathBuf,
    pub shots: Option<PathBuf>,
    pub efi: PathBuf,
    pub disk: Option<PathBuf>,
    pub smp: String,
    pub mem: String,
    pub cpu: Option<String>,
    pub sound: Option<PathBuf>,
    pub gdb: Option<u16>,
    pub nvme4k: bool,
    pub boot_disk: bool,
    pub net: bool,
    pub nic: String,
    /// A display device instead of the standard VGA card, for example `virtio-vga` or `virtio-gpu-pci`.
    pub gpu: Option<String>,
    /// A USB pointer on its own controller: `usb-mouse` or `usb-tablet`.
    pub pointer: Option<String>,
    pub port: u16,
}

impl VmConfig {
    pub fn new(work: impl Into<PathBuf>) -> VmConfig {
        VmConfig {
            work: work.into(),
            shots: None,
            efi: root().join("kernel").join("target").join("x86_64-unknown-uefi").join("release").join("derpos.efi"),
            disk: None,
            smp: "4".into(),
            mem: "512".into(),
            cpu: None,
            sound: None,
            gdb: None,
            nvme4k: false,
            boot_disk: false,
            net: false,
            nic: "e1000".into(),
            gpu: None,
            pointer: None,
            port: 0,
        }
    }
}

fn free_port_pair() -> u16 {
    for _ in 0..200 {
        if let Ok(a) = TcpListener::bind("127.0.0.1:0") {
            if let Ok(addr) = a.local_addr() {
                let p = addr.port();
                if p < 65535 && TcpListener::bind(("127.0.0.1", p + 1)).is_ok() {
                    return p;
                }
            }
        }
    }
    45900
}

fn connect(port: u16) -> Res<TcpStream> {
    for _ in 0..60 {
        sleep(Duration::from_millis(250));
        if let Ok(s) = TcpStream::connect(("127.0.0.1", port)) {
            let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
            let _ = s.set_nodelay(true);
            return Ok(s);
        }
    }
    Err("cannot connect to QEMU".into())
}

/// One read attempt (100 ms timeout); empty when nothing arrived.
fn read_some(s: &mut TcpStream) -> Vec<u8> {
    let mut buf = vec![0u8; 65536];
    match s.read(&mut buf) {
        Ok(0) => {
            sleep(Duration::from_millis(10));
            Vec::new()
        }
        Ok(n) => {
            buf.truncate(n);
            buf
        }
        Err(_) => Vec::new(),
    }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || hay.windows(needle.len()).any(|w| w == needle)
}

fn secs(f: f64) -> Duration {
    Duration::from_secs_f64(f.max(0.0))
}

pub struct Vm {
    child: Option<Child>,
    serial: TcpStream,
    mon: TcpStream,
    log: Vec<u8>,
    pub work: PathBuf,
    pub shots: PathBuf,
    pointer: Option<(i64, i64)>,
}

/// `-accel kvm` when this machine allows it (Linux with a writable /dev/kvm, as on GitHub runners after
/// `chmod`), otherwise nothing: QEMU then emulates in software (TCG), which is many times slower. DERP_ACCEL=tcg
/// forces software emulation (for example to compare). Hardware virtualization is never switched on here.
/// The default CPU model qemu64 asks for `svm`, which a runner cannot give (QEMU warns), so it is switched off; a
/// `-cpu` given later on the command line wins.
pub fn accel_args() -> Vec<String> {
    // DERP_ACCEL=whpx: the Windows Hypervisor Platform, only on request (an optional Windows feature)
    if std::env::var("DERP_ACCEL").is_ok_and(|v| v == "whpx") {
        return ["-accel", "whpx,kernel-irqchip=off"].map(String::from).to_vec();
    }
    let allowed = std::env::var("DERP_ACCEL").map_or(true, |v| v != "tcg");
    let usable = std::fs::OpenOptions::new().read(true).write(true).open("/dev/kvm").is_ok();
    if allowed && usable { ["-accel", "kvm", "-cpu", "qemu64,-svm"].map(String::from).to_vec() } else { Vec::new() }
}

impl Vm {
    /// Prepares the work dir, launches QEMU, connects and waits for the first shell prompt.
    pub fn start(cfg: &VmConfig) -> Res<Vm> {
        let mut vm = Vm::launch(cfg)?;
        if !vm.until(b"derp> ", 120.0) {
            return Err(format!("no shell prompt\n{}", vm.log_text()));
        }
        Ok(vm)
    }

    /// Like `start`, but does not wait for the prompt (the CLI needs the log even when it never comes).
    pub fn launch(cfg: &VmConfig) -> Res<Vm> {
        let (qemu, code, vars) = qemu_paths();
        let work = abs(&cfg.work);
        let shots = abs(cfg.shots.as_deref().unwrap_or(&cfg.work));
        let ioerr = |what: &str, e: std::io::Error| format!("{what}: {e}");
        fs::create_dir_all(work.join("esp").join("EFI").join("BOOT")).map_err(|e| ioerr("work dir", e))?;
        fs::create_dir_all(&shots).map_err(|e| ioerr("shots dir", e))?;
        fs::copy(&cfg.efi, work.join("esp").join("EFI").join("BOOT").join("BOOTX64.EFI"))
            .map_err(|e| ioerr(&format!("efi {}", cfg.efi.display()), e))?;
        fs::copy(&vars, work.join("vars.fd")).map_err(|e| ioerr(&format!("vars {vars}"), e))?;
        let disk = work.join("disk.img");
        let _ = fs::remove_file(&disk);
        match &cfg.disk {
            Some(d) => {
                fs::copy(d, &disk).map_err(|e| ioerr(&format!("disk {}", d.display()), e))?;
            }
            None => make_default_disk(&disk)?,
        }
        let tmp = abs(&root().join(".scratch").join("tmp"));
        let _ = fs::create_dir_all(&tmp);
        let port = if cfg.port == 0 { free_port_pair() } else { cfg.port };

        let mut a: Vec<String> = vec![
            "-machine".into(),
            if std::env::var("DERP_NO_PS2").is_ok() { "q35,i8042=off" } else { "q35" }.into(),
            "-m".into(),
            cfg.mem.clone(),
            "-smp".into(),
            cfg.smp.clone(),
        ];
        a.extend(accel_args());
        if let Some(c) = &cfg.cpu {
            a.extend(["-cpu".into(), c.clone()]);
        }
        if cfg.net {
            a.extend(["-netdev".into(), "user,id=n0".into(), "-device".into(), format!("{},netdev=n0", cfg.nic)]);
        } else {
            a.extend(["-net".into(), "none".into()]);
        }
        if let Some(pointer) = &cfg.pointer {
            a.extend(["-device".into(), "qemu-xhci,id=pointers".into()]);
            // several devices are separated by `;`; one that names its own bus (a hub's port) keeps it
            for device in pointer.split(';').filter(|d| *d != "none") {
                let bus = if device.contains("bus=") { "" } else { ",bus=pointers.0" };
                a.extend(["-device".into(), format!("{device}{bus}")]);
            }
        }
        if let Some(gpu) = &cfg.gpu {
            a.extend(["-vga".into(), "none".into(), "-device".into(), format!("{gpu},id=gpu0")]);
        }
        a.extend(["-display".into(), "none".into()]);
        if let Some(g) = cfg.gdb {
            a.extend(["-gdb".into(), format!("tcp:127.0.0.1:{g}")]);
        }
        if let Some(s) = &cfg.sound {
            // `--sound none`: a codec with an input too (QEMU's wav backend can only play), silence both ways
            let (dev, codec) = match s.to_str() {
                Some("none") => ("none,id=snd0".to_string(), "hda-duplex,audiodev=snd0"),
                _ => (format!("wav,id=snd0,path={}", abs(s).display()), "hda-output,audiodev=snd0"),
            };
            a.extend(["-audiodev".into(), dev, "-device".into(), "intel-hda".into(), "-device".into(), codec.into()]);
        }
        a.extend([
            "-serial".into(),
            format!("tcp:127.0.0.1:{port},server=on,wait=off"),
            "-monitor".into(),
            format!("tcp:127.0.0.1:{},server=on,wait=off", port + 1),
            "-drive".into(),
            format!("if=pflash,format=raw,readonly=on,file={code}"),
            "-drive".into(),
            "if=pflash,format=raw,file=vars.fd".into(),
        ]);
        if !cfg.boot_disk {
            let esp = "format=raw,file=fat:esp,if=none,id=boot,readonly=on";
            a.extend(["-drive", esp, "-device", "virtio-blk-pci,drive=boot,bootindex=1"].map(String::from));
        }
        a.extend(["-drive", "format=raw,file=disk.img,if=none,id=d1", "-device"].map(String::from));
        let disk_device = if cfg.nvme4k {
            "nvme,drive=d1,serial=derp4k,logical_block_size=4096,physical_block_size=4096"
        } else {
            "ide-hd,drive=d1,bus=ide.1"
        };
        let first = if cfg.boot_disk { ",bootindex=0" } else { "" };
        a.push(format!("{disk_device}{first}"));
        let mut command = Command::new(&qemu);
        let mut child = no_window(&mut command)
            .args(&a)
            .current_dir(&work)
            .env("TEMP", &tmp)
            .env("TMP", &tmp)
            .spawn()
            .map_err(|e| format!("cannot start {qemu}: {e}"))?;
        let serial = connect(port);
        let mon = if serial.is_ok() { connect(port + 1) } else { Err(String::new()) };
        match (serial, mon) {
            (Ok(serial), Ok(mon)) => {
                Ok(Vm { child: Some(child), serial, mon, log: Vec::new(), work, shots, pointer: None })
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                Err("cannot connect to QEMU".into())
            }
        }
    }

    /// Reads serial until `mark` appears in new output (or the time runs out).
    pub fn until(&mut self, mark: &[u8], seconds: f64) -> bool {
        let start = self.log.len();
        let end = Instant::now() + secs(seconds);
        while Instant::now() < end {
            let got = read_some(&mut self.serial);
            self.log.extend_from_slice(&got);
            if contains(&self.log[start..], mark) {
                return true;
            }
        }
        false
    }

    /// Reads whatever is pending on serial into the log.
    pub fn drain(&mut self) {
        let got = read_some(&mut self.serial);
        self.log.extend_from_slice(&got);
    }

    pub fn monitor(&mut self, command: &str, wait: f64) {
        self.monitor_output(command, wait);
    }

    /// Sends a monitor command, waits `wait` seconds, returns the reply text.
    pub fn monitor_output(&mut self, command: &str, wait: f64) -> String {
        let _ = self.mon.write_all(format!("{command}\n").as_bytes());
        sleep(secs(wait));
        let mut out = Vec::new();
        loop {
            let got = read_some(&mut self.mon);
            if got.is_empty() {
                break;
            }
            out.extend_from_slice(&got);
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    fn send(&mut self, line: &str) {
        let mut bytes = line.as_bytes().to_vec();
        bytes.push(b'\r');
        for b in bytes {
            let _ = self.serial.write_all(&[b]);
            sleep(Duration::from_millis(10));
        }
    }

    /// Types a line and waits for the next prompt; returns the output since sending.
    pub fn cmd(&mut self, line: &str) -> Res<String> {
        let start = self.log.len();
        self.send(line);
        if !self.until(b"derp> ", 90.0) {
            return Err(format!("no prompt after {line}"));
        }
        Ok(String::from_utf8_lossy(&self.log[start..]).replace('\r', ""))
    }

    pub fn type_line(&mut self, line: &str) {
        self.send(line);
        sleep(Duration::from_millis(1500));
    }

    pub fn log_text(&self) -> String {
        String::from_utf8_lossy(&self.log).replace('\r', "")
    }

    pub fn log_contains(&self, text: &str) -> bool {
        contains(&self.log, text.as_bytes())
    }

    /// Screendump through the monitor, written as PNG to `<shots>/<name>.png`. Returns (w, h, path).
    pub fn screenshot(&mut self, name: &str) -> Res<(usize, usize, PathBuf)> {
        self.screenshot_rgb(name).map(|s| (s.0, s.1, s.2))
    }

    /// Like `screenshot`, with the pixels (RGB, row by row).
    pub fn screenshot_rgb(&mut self, name: &str) -> Res<(usize, usize, PathBuf, Vec<u8>)> {
        let ppm = self.work.join("shot.ppm");
        let _ = fs::remove_file(&ppm);
        self.monitor("screendump shot.ppm", 1.0);
        let mut tries = 0;
        let (w, h, rgb) = loop {
            let data = fs::read(&ppm).unwrap_or_default();
            match read_ppm(&data) {
                Some(v) => break v,
                None if tries < 40 => {
                    tries += 1;
                    sleep(Duration::from_millis(250));
                }
                None => return Err("screendump failed".into()),
            }
        };
        let path = self.shots.join(format!("{name}.png"));
        write_png(&path, w, h, &rgb).map_err(|e| format!("png {}: {e}", path.display()))?;
        println!("screenshot {}", path.display());
        Ok((w, h, path, rgb))
    }

    pub fn key(&mut self, name: &str) {
        self.monitor(&format!("sendkey {name}"), 0.5);
    }

    pub fn click(&mut self) {
        self.monitor("mouse_button 1", 0.2);
        self.monitor("mouse_button 0", 0.6);
    }

    /// A click with the right button (QEMU monitor button mask 2).
    pub fn right_click(&mut self) {
        self.monitor("mouse_button 2", 0.2);
        self.monitor("mouse_button 0", 0.6);
    }

    /// Turns the mouse wheel `steps` notches: positive scrolls up (away from the user), negative down. The monitor's
    /// `mouse_move` sends one wheel notch per call, its third argument only gives the direction (positive: up).
    pub fn wheel(&mut self, steps: i32) {
        for _ in 0..steps.unsigned_abs().min(100) {
            self.monitor(if steps > 0 { "mouse_move 0 0 1" } else { "mouse_move 0 0 -1" }, 0.15);
        }
    }

    pub fn button(&mut self, down: bool) {
        self.monitor(if down { "mouse_button 1" } else { "mouse_button 0" }, 0.3);
    }

    /// Moves the (relative) pointer to x,y; the first call takes a "first-move" screenshot to learn the size.
    pub fn move_mouse(&mut self, x: i64, y: i64) -> Res<()> {
        let (mut px, mut py) = match self.pointer {
            Some(p) => p,
            None => {
                let (w, h, _) = self.screenshot("first-move")?;
                (w as i64 / 2, h as i64 / 2)
            }
        };
        while (px, py) != (x, y) {
            let dx = (x - px).clamp(-100, 100);
            let dy = (y - py).clamp(-100, 100);
            self.monitor(&format!("mouse_move {dx} {dy}"), 0.08);
            px += dx;
            py += dy;
        }
        self.pointer = Some((px, py));
        sleep(Duration::from_millis(300));
        Ok(())
    }

    /// Kills the QEMU process we started (by handle) and reaps it.
    pub fn kill(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for Vm {
    fn drop(&mut self) {
        self.kill();
    }
}

fn make_default_disk(disk: &Path) -> Res<()> {
    // The Rust mkdisk (disk.rs) when it exists, else the Python original during the transition.
    if let Ok(exe) = std::env::current_exe() {
        if let Ok(out) = Command::new(exe).arg("mkdisk").arg(disk).output() {
            if out.status.success() && disk.exists() {
                return Ok(());
            }
        }
    }
    let py = if cfg!(windows) { "python" } else { "python3" };
    let out = Command::new(py)
        .arg("-I")
        .arg(root().join("tools").join("mkdisk.py"))
        .arg(disk)
        .output()
        .map_err(|e| format!("cannot create the disk image: {e}"))?;
    if out.status.success() { Ok(()) } else { Err("cannot create the disk image".into()) }
}

/// Parses a binary PPM (P6); None while the file is missing or incomplete.
pub fn read_ppm(data: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let mut pos = 0;
    let mut lines = Vec::new();
    while lines.len() < 3 {
        let nl = data.get(pos..)?.iter().position(|&b| b == b'\n')?;
        lines.push(&data[pos..pos + nl]);
        pos += nl + 1;
    }
    let size = std::str::from_utf8(lines[1]).ok()?;
    let mut it = size.split_whitespace();
    let w: usize = it.next()?.parse().ok()?;
    let h: usize = it.next()?.parse().ok()?;
    let rgb = data[pos..].to_vec();
    if w == 0 || h == 0 || rgb.len() < w * h * 3 {
        return None;
    }
    Some((w, h, rgb))
}

fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *e = c;
        }
        t
    });
    !data.iter().fold(!0u32, |c, &b| t[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8))
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    let mut body = kind.to_vec();
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend(crc32(&body).to_be_bytes());
}

/// Encodes 8-bit RGB as PNG (filter 0, deflate with the fixed Huffman code).
pub fn encode_png(w: usize, h: usize, rgb: &[u8]) -> Vec<u8> {
    let mut rows = Vec::with_capacity((w * 3 + 1) * h);
    for y in 0..h {
        rows.push(0);
        rows.extend_from_slice(&rgb[y * w * 3..(y + 1) * w * 3]);
    }
    let mut ihdr = Vec::new();
    ihdr.extend((w as u32).to_be_bytes());
    ihdr.extend((h as u32).to_be_bytes());
    ihdr.extend([8, 2, 0, 0, 0]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut png, b"IHDR", &ihdr);
    chunk(&mut png, b"IDAT", &crate::deflate::zlib(&rows));
    chunk(&mut png, b"IEND", &[]);
    png
}

pub fn write_png(path: &Path, w: usize, h: usize, rgb: &[u8]) -> std::io::Result<()> {
    fs::write(path, encode_png(w, h, rgb))
}

fn usage(msg: &str) -> i32 {
    eprintln!("drive: {msg}");
    eprintln!(
        "usage: derptool drive --work <dir> [--shots D] [--efi F] [--disk F] [--smp N] [--mem MiB] [--cpu M] [--sound WAV] [--gdb PORT] [--nvme4k] [--net] [--boot-disk] [--nic M] [--gpu virtio-vga|virtio-gpu-pci] [--pointer usb-mouse|usb-tablet] [--port P] step..."
    );
    2
}

pub fn run(args: &[String]) -> i32 {
    let mut cfg = VmConfig::new("");
    let mut work: Option<String> = None;
    let mut steps: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        i += 1;
        if let Some(rest) = a.strip_prefix("--") {
            let (name, inline) = match rest.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (rest, None),
            };
            if matches!(name, "nvme4k" | "net" | "boot-disk") {
                cfg.boot_disk |= name == "boot-disk";
                if name == "nvme4k" {
                    cfg.nvme4k = true
                } else if name == "net" {
                    cfg.net = true
                }
                continue;
            }
            let value = match inline {
                Some(v) => v,
                None => {
                    if i >= args.len() {
                        return usage(&format!("--{name} needs a value"));
                    }
                    i += 1;
                    args[i - 1].clone()
                }
            };
            match name {
                "work" => work = Some(value),
                "shots" => cfg.shots = Some(value.into()),
                "efi" => cfg.efi = value.into(),
                "disk" => cfg.disk = Some(value.into()),
                "smp" => cfg.smp = value,
                "mem" => cfg.mem = value,
                "cpu" => cfg.cpu = Some(value),
                "sound" => cfg.sound = Some(value.into()),
                "nic" => cfg.nic = value,
                "gpu" => cfg.gpu = Some(value),
                "pointer" => cfg.pointer = Some(value),
                "gdb" => match value.parse() {
                    Ok(p) => cfg.gdb = Some(p),
                    Err(_) => return usage("--gdb needs a port number"),
                },
                "port" => match value.parse() {
                    Ok(p) => cfg.port = p,
                    Err(_) => return usage("--port needs a port number"),
                },
                _ => return usage(&format!("unknown option --{name}")),
            }
        } else {
            steps.push(a.clone());
        }
    }
    let Some(work) = work else { return usage("--work is required") };
    cfg.work = work.into();

    let mut vm = match Vm::launch(&cfg) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let started = std::time::Instant::now();
    let mut failed: Option<String> = None;
    if !vm.until(b"derp> ", 120.0) {
        failed = Some("no shell prompt".into());
    }
    eprintln!("drive: shell prompt after {:.1} s", started.elapsed().as_secs_f64());
    for step in &steps {
        if failed.is_some() {
            break;
        }
        let step_start = std::time::Instant::now();
        let (kind, value) = match step.split_once(':') {
            Some((k, v)) => (k, v),
            None => (step.as_str(), ""),
        };
        match kind {
            "cmd" => {
                if let Err(e) = vm.cmd(value) {
                    failed = Some(e);
                }
            }
            "type" => vm.type_line(value),
            "expect" => {
                // the text is often there already (it came with the last command): wait only when it is not
                if !vm.log_contains(value) {
                    vm.until(value.as_bytes(), 20.0);
                }
                if !vm.log_contains(value) {
                    failed = Some(format!("missing output: {value}"));
                }
            }
            "shot" => {
                if let Err(e) = vm.screenshot(value) {
                    failed = Some(e);
                }
            }
            "screen" => {
                if let Err(e) = crate::shotcheck::step(&mut vm, value) {
                    failed = Some(e);
                }
            }
            "move" => {
                let p = value.split_once(',').and_then(|(x, y)| Some((x.trim().parse().ok()?, y.trim().parse().ok()?)));
                match p {
                    Some((x, y)) => {
                        if let Err(e) = vm.move_mouse(x, y) {
                            failed = Some(e);
                        }
                    }
                    None => failed = Some(format!("bad step {step}")),
                }
            }
            "click" => vm.click(),
            "rclick" => vm.right_click(),
            _ if step.starts_with("button:") => vm.monitor(&format!("mouse_button {}", &step[7..]), 0.3),
            "wheel" => match value.parse::<i32>() {
                Ok(n) => vm.wheel(n),
                Err(_) => failed = Some(format!("bad step {step}")),
            },
            "down" => vm.button(true),
            "up" => vm.button(false),
            "key" => vm.key(value),
            "mon" => {
                // an error of the monitor (a wrong device or drive) would otherwise go unnoticed
                let reply = vm.monitor_output(value, 1.0);
                // `info` commands are asked to be read (e.g. `info registers -a` when the guest hangs)
                if value.starts_with("info") {
                    eprintln!("monitor {value}:\n{}", reply.replace('\r', ""));
                }
                if reply.contains("rror") || reply.contains("not found") || reply.contains("nvalid") {
                    failed = Some(format!(
                        "monitor: {}",
                        reply.find("Error").map_or(reply.trim(), |at| reply[at..].trim()).replace('\n', " | ")
                    ));
                }
            }
            "wait" => match value.parse::<f64>() {
                Ok(s) => sleep(secs(s)),
                Err(_) => failed = Some(format!("bad step {step}")),
            },
            _ => failed = Some(format!("unknown step {step}")),
        }
        let took = step_start.elapsed().as_secs_f64();
        if took > 2.0 && kind != "wait" {
            let shown: String = step.chars().take(60).collect();
            eprintln!("drive: {took:.1} s for {shown}");
        }
    }
    vm.drain();
    vm.kill();
    let text = vm.log_text();
    let start = text.find("DerpOS").unwrap_or(0);
    println!("{}", &text[start..]);
    if text.contains("kernel panic") || text.contains("CPU exception 14") {
        failed = failed.or(Some("the kernel crashed".into()));
    }
    match &failed {
        Some(f) => println!("FAILED: {f}"),
        None => println!("OK"),
    }
    if failed.is_some() { 1 } else { 0 }
}

/// Starts no console window of its own on Windows: a window that appears takes the keyboard focus from whoever
/// is working there.
pub fn no_window(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
}
