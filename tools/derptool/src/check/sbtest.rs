//! Secure Boot test (port of tools/sbtest.py): boots DerpOS on QEMU's SMM firmware with own test keys.
//!
//!     derptool sbtest <unsigned BOOTX64.EFI> <empty work dir>
//!
//! Generates throwaway keys in the work dir (keep it outside the repository) and enrolls them into a QEMU variable
//! store file only. Needs openssl (key generation); the variable store is edited by check/varstore.rs.
//! Environment: QEMU_DIR, PORT, OPENSSL. Everything runs headless.

use super::sign;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

type R<T> = Result<T, String>;

const GUID: &str = "6f1c2a52-5d0e-4a8b-9b53-0c3d9a1e7f10"; // owner of the test keys

struct Ctx {
    work: PathBuf,
    qemu: PathBuf,
    port: u16,
    failures: Vec<String>,
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

fn count(hay: &str, needle: &str) -> usize {
    hay.matches(needle).count()
}

fn run_cmd(prog: &str, args: &[&str]) -> R<()> {
    let out = Command::new(prog)
        .args(args)
        .env("MSYS_NO_PATHCONV", "1")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{prog}: {e}"))?;
    if !out.status.success() {
        return Err(format!("{prog} failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    Ok(())
}

/// Reads from the serial socket until one of the marks shows up in what arrived since the call, or time is up.
fn until(s: &mut TcpStream, p: &mut Child, data: &mut Vec<u8>, marks: &[&[u8]], seconds: u64) -> bool {
    let (start, end) = (data.len(), Instant::now() + Duration::from_secs(seconds));
    let mut buf = vec![0u8; 65536];
    while Instant::now() < end && matches!(p.try_wait(), Ok(None)) {
        match s.read(&mut buf) {
            Ok(n) if n > 0 => data.extend_from_slice(&buf[..n]),
            _ => std::thread::sleep(Duration::from_millis(50)),
        }
        if marks.iter().any(|m| contains(&data[start..], m)) {
            return true;
        }
    }
    false
}

impl Ctx {
    fn path(&self, name: &str) -> PathBuf {
        self.work.join(name)
    }

    fn check(&mut self, name: &str, ok: bool) {
        println!("{}{name}", if ok { "PASS " } else { "FAIL " });
        if !ok {
            self.failures.push(name.to_string());
        }
    }

    /// Boots image; returns (serial output, whether QEMU exited by itself).
    fn boot(&self, name: &str, image: &Path, store: &Path, secure: bool, commands: &[&str]) -> R<(String, bool)> {
        let esp = self.path(name);
        let boot_dir = esp.join("EFI").join("BOOT");
        std::fs::create_dir_all(&boot_dir).map_err(|e| e.to_string())?;
        std::fs::copy(image, boot_dir.join("BOOTX64.EFI")).map_err(|e| e.to_string())?;
        let vars = format!("{name}.vars.fd");
        std::fs::copy(store, self.path(&vars)).map_err(|e| e.to_string())?;
        let log = format!("{name}.log");
        let code = if secure { "edk2-x86_64-secure-code.fd" } else { "edk2-x86_64-code.fd" };
        let exe = self.qemu.join(if cfg!(windows) { "qemu-system-x86_64.exe" } else { "qemu-system-x86_64" });
        let mut cmd = Command::new(exe);
        if secure {
            cmd.args(["-machine", "q35,smm=on", "-global", "driver=cfi.pflash01,property=secure,value=on"]);
        } else {
            cmd.args(["-machine", "q35"]);
        }
        cmd.args(["-m", "512", "-smp", "4", "-net", "none", "-display", "none"])
            .arg("-chardev")
            .arg(format!("socket,id=s0,host=127.0.0.1,port={},server=on,wait=off,logfile={log}", self.port))
            .args(["-serial", "chardev:s0", "-drive"])
            .arg(format!(
                "if=pflash,format=raw,unit=0,readonly=on,file={}",
                self.qemu.join("share").join(code).display()
            ))
            .arg("-drive")
            .arg(format!("if=pflash,format=raw,unit=1,file={vars}"))
            .arg("-drive")
            .arg(format!("format=raw,file=fat:{name},if=none,id=boot,readonly=on"))
            .args(["-device", "virtio-blk-pci,drive=boot,bootindex=1"])
            .current_dir(&self.work);
        let mut p = cmd.spawn().map_err(|e| format!("qemu: {e}"))?;
        let (mut data, mut exited) = (vec![], false);
        let mut conn = None;
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(250));
            if let Ok(s) = TcpStream::connect(("127.0.0.1", self.port)) {
                conn = Some(s);
                break;
            }
        }
        if let Some(mut s) = conn {
            s.set_read_timeout(Some(Duration::from_millis(200))).ok();
            // a prompt, or the firmware giving up on the image
            until(&mut s, &mut p, &mut data, &[b"derp> ", b"Access Denied", b"Security Violation"], 90);
            if contains(&data, b"derp> ") {
                for command in commands {
                    s.write_all(format!("{command}\r").as_bytes()).ok();
                    if *command == "shutdown" {
                        let end = Instant::now() + Duration::from_secs(30);
                        while Instant::now() < end {
                            if matches!(p.try_wait(), Ok(Some(_))) {
                                exited = true;
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(100));
                        }
                        break;
                    }
                    until(&mut s, &mut p, &mut data, &[b"derp> "], 90);
                }
            } else {
                until(&mut s, &mut p, &mut data, &[b"derp> "], 8); // must not appear
            }
        }
        p.kill().ok(); // only the process started here
        p.wait().ok();
        let raw = std::fs::read(self.path(&log)).map_err(|e| format!("{log}: {e}"))?;
        // the checks only look for ASCII text, so a lossy decoding of the code page 437 output is enough
        Ok((String::from_utf8_lossy(&raw).replace('\r', ""), exited))
    }
}

pub fn run(args: &[String]) -> i32 {
    if args.len() != 2 {
        eprintln!("usage: derptool sbtest <unsigned BOOTX64.EFI> <empty work dir>");
        return 2;
    }
    match go(&args[0], &args[1]) {
        Ok(failed) => failed as i32,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn go(efi: &str, work: &str) -> R<bool> {
    let env = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
    let efi = std::path::absolute(efi).map_err(|e| e.to_string())?;
    let work = std::path::absolute(work).map_err(|e| e.to_string())?;
    let qemu = PathBuf::from(env("QEMU_DIR", r"F:\qemu"));
    let port: u16 = env("PORT", "45881").parse().map_err(|_| "bad PORT")?;
    let openssl = env("OPENSSL", "openssl");
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    if std::fs::read_dir(&work).map_err(|e| e.to_string())?.next().is_some() {
        return Err(format!("{} is not empty", work.display()));
    }
    let mut c = Ctx { work, qemu, port, failures: vec![] };
    let p = |c: &Ctx, n: &str| c.path(n).to_string_lossy().into_owned();
    for key in ["PK", "KEK", "db", "other"] {
        run_cmd(
            &openssl,
            &[
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-sha256",
                "-days",
                "30",
                "-subj",
                &format!("/CN=DerpOS test {key}/"),
                "-keyout",
                &p(&c, &format!("{key}.key")),
                "-out",
                &p(&c, &format!("{key}.pem")),
            ],
        )?;
    }
    let empty = c.qemu.join("share").join("edk2-i386-vars.fd");
    let enrolled = c.path("enrolled.vars.fd");
    super::varstore::enroll(
        &empty.to_string_lossy(),
        &enrolled.to_string_lossy(),
        GUID,
        &p(&c, "PK.pem"),
        &p(&c, "KEK.pem"),
        &p(&c, "db.pem"),
    )?;

    let efi_s = efi.to_string_lossy().into_owned();
    for (key, target) in [("db", "signed.efi"), ("other", "otherkey.efi")] {
        sign::sign_file(&p(&c, &format!("{key}.key")), &p(&c, &format!("{key}.pem")), &efi_s, &p(&c, target))?;
    }
    let mut image = std::fs::read(c.path("signed.efi")).map_err(|e| e.to_string())?;
    let le32 = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize;
    let pe = le32(&image, 0x3C);
    let text = pe + 24 + u16::from_le_bytes([image[pe + 20], image[pe + 21]]) as usize; // first section header
    if &image[text..text + 5] != b".text" {
        return Err("first section is not .text".into());
    }
    let (size, start) = (le32(&image, text + 16), le32(&image, text + 20));
    image[start + size - 1] ^= 1; // padding at the end of the code: harmless if it ran
    std::fs::write(c.path("tampered.efi"), &image).map_err(|e| e.to_string())?;

    let (signed, plain) = (c.path("signed.efi"), c.path("signed.efi"));
    let (o, exited) =
        c.boot("signed", &signed, &enrolled, true, &["secureboot", "cpus", "reboot", "secureboot", "shutdown"])?;
    c.check("signed image boots with Secure Boot", o.contains("Secure Boot: enabled") && o.contains("CPU 3:"));
    c.check("reboot comes back up", count(&o, " (x86-64, UEFI, Rust) ") == 2 && count(&o, "derp> secureboot") == 2);
    c.check("shutdown powers the machine off", exited);
    for (name, file) in
        [("unsigned", efi.clone()), ("tampered", c.path("tampered.efi")), ("otherkey", c.path("otherkey.efi"))]
    {
        let (o, _) = c.boot(name, &file, &enrolled, true, &[])?;
        c.check(
            &format!("{name} image is refused"),
            !o.contains("(x86-64, UEFI, Rust)") && (o.contains("Access Denied") || o.contains("Security Violation")),
        );
    }
    let (o, _) = c.boot("setupmode", &efi, &empty, true, &["secureboot"])?;
    c.check("unsigned image boots in setup mode", o.contains("Secure Boot: disabled (setup mode"));
    let (o, exited) = c.boot("plain", &plain, &empty, false, &["secureboot", "shutdown"])?;
    c.check(
        "signed image boots on firmware without Secure Boot",
        o.contains("derp> secureboot\nSecure Boot: ") && exited,
    );

    println!("{} {}", if c.failures.is_empty() { "all passed" } else { "FAILURES:" }, c.failures.join(", "));
    Ok(!c.failures.is_empty())
}
