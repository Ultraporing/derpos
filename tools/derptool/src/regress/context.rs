//! context

use super::*;

/// How many QEMUs were started (a boot that is started again counts again).
pub static BOOTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub struct R {
    pub name: &'static str,
    pub build: PathBuf,
    /// the work directory of this group
    pub work: PathBuf,
    pub image: Option<PathBuf>,
    pub qemu_dir: PathBuf,
    pub tmp: PathBuf,
    pub web_port: u16,
    pub udisk: PathBuf,
    pub esp_ready: std::cell::Cell<bool>,
    pub lines: Vec<String>,
    pub names: Vec<String>,
    pub failures: Vec<String>,
}

pub fn cargo_build(root: &Path, tmp: &Path, dir: &str, env: &[(&str, String)]) {
    let mut c = command("cargo", tmp);
    c.args(["build", "--release"]).current_dir(root.join(dir));
    for (k, v) in env {
        c.env(k, v);
    }
    let out = c.output().unwrap_or_else(|e| fatal(&format!("cannot run cargo: {e}")));
    if !out.status.success() {
        fatal(&format!("cargo build in {dir} failed:\n{}", last_chars(&String::from_utf8_lossy(&out.stderr), 2000)));
    }
}

impl R {
    pub fn check(&mut self, name: &str, ok: bool) {
        self.lines.push(format!("{}{}", if ok { "PASS " } else { "FAIL " }, name));
        self.names.push(name.to_string());
        if !ok {
            self.failures.push(name.to_string());
        }
    }

    /// A line of diagnostics, printed with the results of the group.
    pub fn say(&mut self, text: String) {
        self.lines.push(text);
    }

    pub fn cmd(&self, prog: impl AsRef<std::ffi::OsStr>) -> Command {
        command(prog, &self.tmp)
    }

    /// Runs `derptool <name> args`. Returns (exit code, stdout, stderr).
    pub fn tool(&self, name: &str, args: &[String]) -> (i32, String, String) {
        let exe = std::env::current_exe().unwrap_or_else(|_| fatal("cannot find derptool itself"));
        let out =
            self.cmd(&exe).arg(name).args(args).output().unwrap_or_else(|e| fatal(&format!("cannot run {name}: {e}")));
        let code = out.status.code().unwrap_or(-1);
        if code == 2 {
            fatal(&format!("derptool {name} is not available (exit 2): {}", String::from_utf8_lossy(&out.stderr)));
        }
        (code, String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
    }

    pub fn tool_ok(&self, name: &str, args: &[String]) {
        let (code, _, err) = self.tool(name, args);
        if code != 0 {
            fatal(&format!("{name} failed ({code}): {err}"));
        }
    }

    pub fn new_disk(&self, name: &str) -> PathBuf {
        let path = self.work.join(name);
        let _ = fs::remove_file(&path);
        self.tool_ok("mkdisk", &[s_(&path)]);
        path
    }

    /// A FAT32 stick that DerpOS can boot from and write to (the usual vvfat esp is FAT16 and read only), built with
    /// DerpOS itself. `conf` becomes its `derpos.conf` (written as the `write` command takes it).
    pub fn boot_stick(&mut self, name: &str, conf: &str) -> PathBuf {
        self.boot_stick_with(name, conf, &[])
    }

    /// Like `boot_stick`, with more files in its root (`name`, text as `write` takes it).
    pub fn boot_stick_with(&mut self, name: &str, conf: &str, extra: &[(&str, &str)]) -> PathBuf {
        let path = self.work.join(name);
        let _ = fs::remove_file(&path);
        let efi = self.build.join("esp").join("EFI").join("BOOT").join("BOOTX64.EFI");
        self.tool_ok("mkdisk", &[s_(&path), format!("K.EFI={}", efi.display())]);
        let mut steps = steps![
            "mount d0p1 -w",
            "mkdir EFI",
            "mkdir EFI/BOOT",
            "cp K.EFI EFI/BOOT/BOOTX64.EFI",
            format!("write derpos.conf {conf}")
        ];
        steps.extend(extra.iter().map(|(file, text)| Step::from(format!("write {file} {text}"))));
        steps.extend(steps!["ls EFI/BOOT", "umount"]);
        let ls = 5 + extra.len();
        let made = self.boot(self.ide(name, false), steps);
        if !made[ls].contains("BOOTX64.EFI") {
            self.say(format!(
                "making the boot stick failed: {:?}",
                (0..ls + 2).map(|i| made[i].clone()).collect::<Vec<_>>()
            ));
        }
        path
    }

    pub fn disk_ok(&self, path: &Path) -> bool {
        self.tool("mkdisk", &["--check".to_string(), s_(path)]).0 == 0
    }

    pub fn qemu_exe(&self) -> PathBuf {
        self.qemu_dir.join(if cfg!(windows) { "qemu-system-x86_64.exe" } else { "qemu-system-x86_64" })
    }

    /// Boots one QEMU with the extra arguments and runs the steps; returns the output per command. A QEMU that does
    /// not come up (died, no connection) is started again, up to three times.
    pub fn boot(&self, extra: Vec<String>, steps: Vec<Step>) -> Outs {
        for _ in 0..3 {
            if let Some(o) = self.boot_once(&extra, &steps) {
                return o;
            }
            eprintln!("[{}] QEMU did not come up, starting it again", self.name);
        }
        eprintln!("[{}] boot: cannot connect to QEMU", self.name);
        Outs(vec![String::new(); 64])
    }

    pub fn boot_once(&self, extra: &[String], steps: &[Step]) -> Option<Outs> {
        let share = self.qemu_dir.join("share");
        let _ = fs::copy(share.join("edk2-i386-vars.fd"), self.work.join("vars.fd"));
        if !self.esp_ready.get() {
            rmtree(&self.work.join("esp"));
            if let Err(e) = copy_dir(&self.build.join("esp"), &self.work.join("esp")) {
                fatal(&format!("cannot copy the esp: {e}"));
            }
            self.esp_ready.set(true);
        }
        BOOTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let port = free_port();
        let monitor = free_port();
        let mut args = crate::driver::accel_args();
        args.extend(sv![
            "-machine",
            "q35",
            "-m",
            "512",
            "-smp",
            "4",
            "-net",
            "none",
            "-display",
            "none",
            "-monitor",
            format!("tcp:127.0.0.1:{monitor},server=on,wait=off"),
            "-serial",
            format!("tcp:127.0.0.1:{port},server=on,wait=off"),
            "-drive",
            format!("if=pflash,format=raw,readonly=on,file={}", share.join("edk2-x86_64-code.fd").display()),
            "-drive",
            "if=pflash,format=raw,file=vars.fd",
            "-drive",
            "format=raw,file=fat:esp,if=none,id=boot,readonly=on",
            "-device",
            "virtio-blk-pci,drive=boot,bootindex=1"
        ]);
        args.extend(extra.iter().cloned());
        let mut q = Qemu(
            self.cmd(self.qemu_exe())
                .args(&args)
                .current_dir(&self.work)
                .stderr(Stdio::null())
                .spawn()
                .unwrap_or_else(|e| fatal(&format!("cannot start QEMU: {e}"))),
        );
        let mut conn = None;
        let give_up = Instant::now() + Duration::from_secs(40);
        while Instant::now() < give_up {
            if let Ok(Some(_)) = q.0.try_wait() {
                return None;
            }
            if let Ok(s) = TcpStream::connect(("127.0.0.1", port)) {
                let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
                conn = Some(Conn { stream: s, log: Vec::new(), closed: false, after: 0 });
                break;
            }
            sleep(Duration::from_millis(50));
        }
        let mut c = conn?;
        c.until(b"derp> ", 90.0);
        if c.closed {
            return None;
        }
        c.after = c.log.len();
        let mut outputs = Vec::new();
        let mut carry = String::new();
        let mut mon: Option<TcpStream> = None;
        let mut unanswered = 0; // commands in a row after which no prompt came
        for step in steps {
            let (bytes, echo) = match step {
                Step::W(secs) => {
                    sleep(Duration::from_secs_f64(*secs));
                    continue;
                }
                Step::M(command) => {
                    // a QEMU monitor command (media change); the connection is made at the first one
                    if mon.is_none() {
                        mon = TcpStream::connect(("127.0.0.1", monitor)).ok();
                    }
                    if let Some(m) = mon.as_mut() {
                        let _ = m.write_all(format!("{command}\r\n").as_bytes());
                    }
                    sleep(Duration::from_millis(500));
                    continue;
                }
                Step::N(bytes) => {
                    let _ = c.stream.write_all(bytes);
                    continue;
                }
                Step::A(mark, secs) => {
                    // like U, but only what came up to the text is kept, and added to what is carried
                    let from = c.after;
                    let all = c.wait_from(from, None, mark.as_bytes(), *secs);
                    let kept = if c.after > from {
                        String::from_utf8_lossy(&c.log[from..c.after]).replace('\r', "")
                    } else {
                        all
                    };
                    carry.push_str(&kept);
                    continue;
                }
                Step::U(mark, secs) => {
                    // output that arrived since the last prompt counts too (it may have come while that was read)
                    let from = c.after;
                    let text = c.wait_from(from, None, mark.as_bytes(), *secs);
                    carry.push_str(&text);
                    continue;
                }
                Step::C(s) => {
                    // a plain ASCII line is echoed back as typed: the prompt only counts after that
                    let plain = s.bytes().all(|b| (0x20..0x7f).contains(&b));
                    (s.clone().into_bytes(), if plain && !s.is_empty() { Some(s.clone().into_bytes()) } else { None })
                }
                Step::B(b) => (b.clone(), None),
            };
            let mut line = bytes;
            line.push(b'\r');
            let start = c.log.len();
            let _ = c.stream.write_all(&line);
            let out = c.wait_from(start, echo.as_deref(), b"derp> ", 60.0);
            if c.after > start {
                unanswered = 0;
            } else {
                unanswered += 1;
                let typed = String::from_utf8_lossy(&line);
                eprintln!("[{}] no prompt after: {} ({} bytes came)", self.name, typed.trim(), out.len());
            }
            outputs.push(carry + &out);
            carry = String::new();
            if unanswered == 3 || c.closed {
                // a crashed or hung kernel: every further step would only wait out its time
                eprintln!("[{}] FAILED: the VM does not answer any more, its remaining steps are skipped", self.name);
                break;
            }
        }
        if let Ok(path) = std::env::var("DERP_SERIAL_DUMP") {
            let _ = fs::write(path, &c.log);
        }
        drop(q);
        outputs.extend(std::iter::repeat_n(String::new(), 64));
        Some(Outs(outputs))
    }

    /// Runs the desktop driver (`derptool drive`) in a fresh work dir; returns (success, its stdout).
    pub fn gui(&self, sub: &str, disk: Option<&Path>, steps: &[&str]) -> (bool, String) {
        self.gui_with(sub, disk, &[], steps)
    }

    /// Like `gui`, with more arguments for the driver (before the steps).
    pub fn gui_with(&self, sub: &str, disk: Option<&Path>, extra: &[&str], steps: &[&str]) -> (bool, String) {
        let w = self.work.join(sub);
        rmtree(&w);
        let _ = fs::create_dir_all(&w);
        let exe = std::env::current_exe().unwrap_or_else(|_| fatal("cannot find derptool itself"));
        let outfile = self.work.join(format!("{sub}.out.txt"));
        let f =
            fs::File::create(&outfile).unwrap_or_else(|e| fatal(&format!("cannot create {}: {e}", outfile.display())));
        let mut c = self.cmd(exe);
        c.arg("drive").arg("--work").arg(&w);
        if let Some(d) = disk {
            c.arg("--disk").arg(d);
        }
        c.arg("--efi").arg(self.build.join("esp").join("EFI").join("BOOT").join("BOOTX64.EFI"));
        c.arg("--port").arg(free_port().to_string());
        c.args(extra);
        c.args(steps);
        c.stdout(f).stderr(Stdio::null());
        BOOTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut child = c.spawn().unwrap_or_else(|e| fatal(&format!("cannot start the desktop driver: {e}")));
        let end = Instant::now() + Duration::from_secs(240);
        let ok = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st.success(),
                Ok(None) if Instant::now() < end => sleep(Duration::from_millis(100)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
            }
        };
        (ok, fs::read(&outfile).map(|b| String::from_utf8_lossy(&b).replace('\r', "")).unwrap_or_default())
    }

    pub fn ide(&self, file: &str, snapshot: bool) -> Vec<String> {
        sv![
            "-drive",
            format!("format=raw,file={file},if=none,id=u{}", if snapshot { ",snapshot=on" } else { "" }),
            "-device",
            "ide-hd,drive=u,bus=ide.1"
        ]
    }

    /// A disk on port `port` of the q35 AHCI controller (the n-th disk of the system is d{n}), with the drive id `id`.
    pub fn ide_n(&self, file: &str, id: &str, port: usize, snapshot: bool) -> Vec<String> {
        sv![
            "-drive",
            format!("format=raw,file={file},if=none,id={id}{}", if snapshot { ",snapshot=on" } else { "" }),
            "-device",
            format!("ide-hd,drive={id},bus=ide.{port}")
        ]
    }

    /// The group's own copy of the demo stick.
    pub fn u(&self) -> Vec<String> {
        self.ide("user.img", false)
    }

    /// A CD-ROM drive on USB (2048 byte blocks), holding the image `d`.
    pub fn usb_cd(&self, d: &str) -> Vec<String> {
        sv![
            "-device",
            "qemu-xhci,id=x",
            "-drive",
            format!("format=raw,file={d},if=none,id=c1,media=cdrom,readonly=on"),
            "-device",
            "usb-storage,bus=x.0,drive=c1"
        ]
    }

    pub fn attach(&self, kind: &str, d: &str) -> Vec<String> {
        match kind {
            "ahci" => {
                sv!["-drive", format!("format=raw,file={d},if=none,id=d1"), "-device", "ide-hd,drive=d1,bus=ide.1"]
            }
            "nvme" => {
                sv!["-drive", format!("format=raw,file={d},if=none,id=d1"), "-device", "nvme,drive=d1,serial=derp1"]
            }
            "uas" | "uas-hs" => sv![
                "-device",
                super::uas::uas_controller(kind),
                "-drive",
                format!("format=raw,file={d},if=none,id=d1"),
                "-device",
                "usb-uas,id=uas,bus=x.0",
                "-device",
                "scsi-hd,bus=uas.0,scsi-id=0,lun=0,drive=d1"
            ],
            _ => sv![
                "-device",
                "qemu-xhci,id=x",
                "-drive",
                format!("format=raw,file={d},if=none,id=d1"),
                "-device",
                "usb-storage,bus=x.0,drive=d1"
            ],
        }
    }
}
