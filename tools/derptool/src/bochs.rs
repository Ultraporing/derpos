//! `derptool bochs`: DerpOS headless in Bochs, which emulates Intel VT-x (QEMU without KVM does not), so that the
//! VT-x side of the virtual machines can be tested on any PC.
//!
//!     derptool bochs --work <empty dir> [--efi F] [--disk raw.img] [--cpu model] [--cpus N] command...
//!
//! Bochs is found through the variable BOCHS_DIR: the folder with bochs, its ROM images and an OVMF
//! (RELEASEX64_OVMF.fd), as in the Windows release. The disk is attached as a USB disk. Nothing opens a window: no
//! display, no log event may ask, and on Windows Bochs runs on a hidden desktop.

#[cfg(windows)]
mod hidden;

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

const OVMF: &str = "RELEASEX64_OVMF.fd";

/// The Bochs folder, if this machine has one.
pub fn dir() -> Option<PathBuf> {
    // Bochs runs in the work folder: a relative BOCHS_DIR means the caller's
    let dir = std::path::absolute(std::env::var_os("BOCHS_DIR")?).ok()?;
    (exe(&dir).is_file() && dir.join(OVMF).is_file()).then_some(dir)
}

fn exe(dir: &Path) -> PathBuf {
    dir.join(if cfg!(windows) { "bochs.exe" } else { "bochs" })
}

#[cfg(windows)]
use hidden::Child;

#[cfg(not(windows))]
struct Child(std::process::Child);

#[cfg(not(windows))]
impl Child {
    fn spawn(exe: &Path, arguments: &str, directory: &Path) -> Result<Child, String> {
        use std::process::{Command, Stdio};
        let child = Command::new(exe)
            .args(arguments.split(' '))
            .current_dir(directory)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        child.map(Child).map_err(|e| format!("cannot start {}: {e}", exe.display()))
    }

    fn running(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
}

#[cfg(not(windows))]
impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn config(dir: &Path, cpu: &str, cpus: u32, port: u16, disk: bool) -> String {
    let rom = |name: &str| dir.join(name).display().to_string();
    let usb = if disk { "usb_xhci: port1=disk, options1=\"speed:super, path:disk.img\"\n" } else { "" };
    // `warn` and `panic` ask by default, in a message box
    format!(
        "display_library: nogui\n\
         panic: action=fatal\nerror: action=report\nwarn: action=report\ninfo: action=report\ndebug: action=ignore\n\
         memory: guest=512, host=512\n\
         cpu: model={cpu}, count={cpus}, ips=200000000, reset_on_triple_fault=0, ignore_bad_msrs=1\n\
         romimage: file=\"{}\", address=0xffc00000\n\
         vgaromimage: file=\"{}\"\nvga: extension=vbe\n\
         pci: enabled=1, chipset=i440fx, slot1=pcivga\n\
         fw_cfg: enabled=1\n\
         com1: enabled=1, mode=socket-client, dev=127.0.0.1:{port}\n\
         ata0: enabled=1, ioaddr1=0x1f0, ioaddr2=0x3f0, irq=14\n\
         ata0-master: type=disk, mode=vvfat, path=\"esp\", journal=\"vvfat.redolog\"\n\
         boot: disk\nclock: sync=none, time0=utc\nspeaker: enabled=0\nlog: bochs.log\n{usb}",
        rom(OVMF),
        rom("VGABIOS-lgpl-latest.bin"),
    )
}

/// A running Bochs with DerpOS at its shell; dropping it ends it.
pub struct Bochs {
    child: Child,
    serial: TcpStream,
    log: Vec<u8>,
}

impl Bochs {
    /// Boots the kernel `efi` in `work` (emptied of what an earlier run left there) with `disk` as a USB disk.
    pub fn start(
        dir: &Path,
        work: &Path,
        efi: &Path,
        disk: Option<&Path>,
        cpu: &str,
        cpus: u32,
    ) -> Result<Bochs, String> {
        let io = |what: &str, e: std::io::Error| format!("{what}: {e}");
        let boot = work.join("esp").join("EFI").join("BOOT");
        let _ = fs::remove_dir_all(work.join("esp"));
        fs::create_dir_all(&boot).map_err(|e| io("work dir", e))?;
        fs::copy(efi, boot.join("BOOTX64.EFI")).map_err(|e| io("kernel", e))?;
        // a Bochs that was ended leaves its lock behind, and the next one would panic
        let _ = fs::remove_file(work.join("disk.img.lock"));
        if let Some(disk) = disk {
            fs::copy(disk, work.join("disk.img")).map_err(|e| io("disk", e))?;
        }
        let (line, port) = crate::driver::listen(0)?;
        fs::write(work.join("bochsrc.txt"), config(dir, cpu, cpus, port, disk.is_some()))
            .map_err(|e| io("bochsrc", e))?;
        let mut child = Child::spawn(&exe(dir), "-q -f bochsrc.txt", work)?;
        let end = Instant::now() + Duration::from_secs(60);
        let serial = loop {
            if let Ok((serial, _)) = line.accept() {
                break serial;
            }
            if !child.running() || Instant::now() >= end {
                return Err(format!("Bochs did not come up, see {}", work.join("bochs.log").display()));
            }
            sleep(Duration::from_millis(20));
        };
        serial.set_nonblocking(false).map_err(|e| io("serial", e))?;
        serial.set_read_timeout(Some(Duration::from_millis(100))).map_err(|e| io("serial", e))?;
        let mut bochs = Bochs { child, serial, log: Vec::new() };
        if !bochs.until(0, "derp> ", 240.0) {
            return Err(format!("no shell prompt under Bochs:\n{}", bochs.text(0)));
        }
        Ok(bochs)
    }

    /// Where the output stands now.
    pub fn mark(&self) -> usize {
        self.log.len()
    }

    /// The output since `from`.
    pub fn text(&self, from: usize) -> String {
        String::from_utf8_lossy(&self.log[from..]).replace('\r', "")
    }

    /// Reads until `mark` appears in the output since `from`.
    pub fn until(&mut self, from: usize, mark: &str, seconds: f64) -> bool {
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        let mut buffer = [0; 4096];
        loop {
            if self.log[from..].windows(mark.len()).any(|w| w == mark.as_bytes()) {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
            match self.serial.read(&mut buffer) {
                Ok(0) => return false, // Bochs is gone
                Ok(n) => self.log.extend_from_slice(&buffer[..n]),
                Err(_) if !self.child.running() => return false,
                Err(_) => {}
            }
        }
    }

    /// Sends bytes as typed.
    pub fn send(&mut self, bytes: &[u8]) {
        for &b in bytes {
            let _ = self.serial.write_all(&[b]);
            sleep(Duration::from_millis(10));
        }
    }

    /// Types a command line and returns its output up to the next prompt.
    pub fn cmd(&mut self, line: &str) -> String {
        let from = self.mark();
        self.send(line.as_bytes());
        self.send(b"\r");
        // the echo first: a prompt still under way from before cannot end the wait
        let head: String = line.chars().take(8).collect();
        if self.until(from, &head, 30.0) {
            let typed = from + self.log[from..].windows(head.len()).position(|w| w == head.as_bytes()).unwrap_or(0);
            self.until(typed, "derp> ", 120.0);
        }
        self.text(from)
    }
}

pub fn run(args: &[String]) -> i32 {
    let usage = || {
        eprintln!(
            "usage: BOCHS_DIR=<dir> derptool bochs --work <dir> [--efi F] [--disk F] [--cpu M] [--cpus N] command..."
        );
        2
    };
    let mut work = None;
    let mut disk = None;
    let mut efi = PathBuf::from("build-rs/esp/EFI/BOOT/BOOTX64.EFI");
    let mut cpu = "corei7_haswell_4770".to_string();
    let mut cpus = 1;
    let mut commands = Vec::new();
    let mut rest = args.iter();
    while let Some(a) = rest.next() {
        match a.as_str() {
            "--work" => work = rest.next().map(PathBuf::from),
            "--disk" => disk = rest.next().map(PathBuf::from),
            "--efi" => efi = rest.next().map(PathBuf::from).unwrap_or(efi),
            "--cpu" => cpu = rest.next().cloned().unwrap_or(cpu),
            "--cpus" => cpus = rest.next().and_then(|n| n.parse().ok()).unwrap_or(cpus),
            _ => commands.push(a.clone()),
        }
    }
    let Some(work) = work else { return usage() };
    let Some(dir) = dir() else {
        eprintln!("bochs: set BOCHS_DIR to a Bochs folder with {OVMF}");
        return 2;
    };
    match Bochs::start(&dir, &work, &efi, disk.as_deref(), &cpu, cpus) {
        Ok(mut bochs) => {
            print!("{}", bochs.text(0));
            for command in commands {
                print!("{}", bochs.cmd(&command));
            }
            println!();
            0
        }
        Err(e) => {
            eprintln!("bochs: {e}");
            1
        }
    }
}
