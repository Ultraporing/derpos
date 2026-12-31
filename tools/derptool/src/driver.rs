//! Port of .claude/skills/run-derpos/driver.py: boots DerpOS headless in QEMU and drives it
//! (serial commands, keys, mouse, screenshots). std only.
//!
//! CLI: `derptool drive --work <dir> [options] step [step ...]`
//!   options: --shots <dir> --efi <file> --disk <img> --smp N --mem MiB --cpu <model> --sound <wav | none (duplex codec, silence)>
//!            --gdb <port> --nvme4k --net --boot-disk (start from the --disk image, not the esp folder) --nic <model> --nic2 <model> --before <monitor command, repeatable> --qemu <QEMU argument, repeatable> --gpu <display device> --pointer <usb device> --port <port QEMU connects its serial line to; monitor = port+1; default: free ones>
//!   steps:   cmd:<line> type:<line> expect:<text> new:<text> shot:<name> move:<x>,<y> click rclick down up wheel:<n> key:<name> wait:<seconds>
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
//!   `Vm::boot(&VmConfig)`                like `start`, with the machine also when no prompt came (boot.rs)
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

mod boot;
mod cli;
mod png;
mod vm;

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread::sleep;
use std::time::{Duration, Instant};

pub use cli::run;
#[allow(unused_imports)] // encode_png is library API (see above) without a caller yet
pub use png::{encode_png, read_ppm, write_png};
pub use vm::{Vm, accel_args, accept, listen};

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

/// The firmware code image the test machine starts with (also used as the firmware of the guest under test).
pub fn firmware_code() -> String {
    qemu_paths().1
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
    /// A second network card on a network of its own (`n1`; `--nic` is `n0`).
    pub nic2: Option<String>,
    /// Monitor commands sent before the machine starts, for example `set_link n0 off`.
    pub before: Vec<String>,
    /// A display device instead of the standard VGA card, for example `virtio-vga` or `virtio-gpu-pci`.
    pub gpu: Option<String>,
    /// Further arguments for QEMU, as they are (`--qemu -device --qemu usb-uas`).
    pub qemu: Vec<String>,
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
            nic2: None,
            before: Vec::new(),
            qemu: Vec::new(),
            gpu: None,
            pointer: None,
            port: 0,
        }
    }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || hay.windows(needle.len()).any(|w| w == needle)
}

fn secs(f: f64) -> Duration {
    Duration::from_secs_f64(f.max(0.0))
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
