//! The QEMU child: launch, serial and monitor connections, keys, mouse and screenshots.

use super::*;

/// A port of this machine for QEMU to connect to (0: any free one). The listener is kept until QEMU has connected: a
/// port that is only looked up and let go again for QEMU to listen on can be taken in between, and then this program
/// would talk to the machine of somebody else.
pub fn listen(port: u16) -> Res<(TcpListener, u16)> {
    let fail = |e: std::io::Error| format!("cannot listen on port {port}: {e}");
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(fail)?;
    listener.set_nonblocking(true).map_err(fail)?;
    let port = listener.local_addr().map_err(fail)?.port();
    Ok((listener, port))
}

/// The connection of the QEMU just started; an error when it ends or does not connect in time.
pub fn accept(listener: &TcpListener, child: &mut Child, seconds: f64) -> Res<TcpStream> {
    let end = Instant::now() + secs(seconds);
    loop {
        if let Ok((s, _)) = listener.accept() {
            s.set_nonblocking(false).map_err(|e| format!("connection of QEMU: {e}"))?;
            let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
            let _ = s.set_nodelay(true);
            return Ok(s);
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("QEMU ended at the start ({status})"));
        }
        if Instant::now() >= end {
            return Err("QEMU did not connect".into());
        }
        sleep(Duration::from_millis(20));
    }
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
/// The default CPU model qemu64 asks for `svm`, which a runner cannot give (QEMU warns), so it is switched off under
/// KVM. SMEP and SMAP, which qemu64 lacks, are added: every test then runs with the kernel's guard on program memory,
/// and an access that forgot it halts the machine. A `-cpu` given later on the command line wins.
pub fn accel_args() -> Vec<String> {
    // DERP_ACCEL=whpx: the Windows Hypervisor Platform, only on request (an optional Windows feature)
    if std::env::var("DERP_ACCEL").is_ok_and(|v| v == "whpx") {
        return ["-accel", "whpx,kernel-irqchip=off"].map(String::from).to_vec();
    }
    let allowed = std::env::var("DERP_ACCEL").map_or(true, |v| v != "tcg");
    let usable = std::fs::OpenOptions::new().read(true).write(true).open("/dev/kvm").is_ok();
    let args: &[&str] = if allowed && usable {
        &["-accel", "kvm", "-cpu", "qemu64,-svm,+smep,+smap"]
    } else {
        &["-cpu", "qemu64,+smep,+smap"]
    };
    args.iter().map(|a| a.to_string()).collect()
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
        let (serial_line, serial_port) = listen(cfg.port)?;
        let (monitor_line, monitor_port) = listen(if cfg.port == 0 { 0 } else { cfg.port.saturating_add(1) })?;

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
            // a USB network card (`--nic usb-net`) sits on a controller of its own
            if cfg.nic.starts_with("usb-") {
                a.extend(["-device".into(), "qemu-xhci,id=usbnet".into()]);
                a.extend([
                    "-netdev".into(),
                    "user,id=n0".into(),
                    "-device".into(),
                    format!("{},netdev=n0,bus=usbnet.0,id=nic0", cfg.nic),
                ]);
            } else {
                a.extend(["-netdev".into(), "user,id=n0".into(), "-device".into(), format!("{},netdev=n0", cfg.nic)]);
                // a packet capture of what the card sends and receives, for finding why a driver is silent
                if let Some(file) = std::env::var_os("DRIVE_PCAP") {
                    a.extend([
                        "-object".into(),
                        format!("filter-dump,id=f1,netdev=n0,file={}", file.to_string_lossy()),
                    ]);
                }
            }
        } else {
            a.extend(["-net".into(), "none".into()]);
        }
        if let Some(nic) = &cfg.nic2 {
            let mut device = format!("{nic},netdev=n1");
            if nic.starts_with("usb-") {
                a.extend(["-device".into(), "qemu-xhci,id=usbnet2".into()]);
                device += ",bus=usbnet2.0";
            }
            a.extend(["-netdev".into(), "user,id=n1".into(), "-device".into(), device]);
        }
        if !cfg.before.is_empty() {
            a.push("-S".into()); // paused until those commands are in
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
            format!("tcp:127.0.0.1:{serial_port}"),
            "-monitor".into(),
            format!("tcp:127.0.0.1:{monitor_port}"),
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
        a.extend(cfg.qemu.iter().cloned());
        let mut command = Command::new(&qemu);
        let mut child = no_window(&mut command)
            .args(&a)
            .current_dir(&work)
            .env("TEMP", &tmp)
            .env("TMP", &tmp)
            .spawn()
            .map_err(|e| format!("cannot start {qemu}: {e}"))?;
        let lines = accept(&serial_line, &mut child, 40.0)
            .and_then(|serial| Ok((serial, accept(&monitor_line, &mut child, 40.0)?)));
        match lines {
            Ok((serial, mon)) => {
                let mut vm = Vm { child: Some(child), serial, mon, log: Vec::new(), work, shots, pointer: None };
                if !cfg.before.is_empty() {
                    for command in &cfg.before {
                        let reply = vm.monitor_output(command, 0.5);
                        if reply.contains("rror") || reply.contains("not found") {
                            return Err(format!("monitor: {command}: {}", reply.trim()));
                        }
                    }
                    vm.monitor("cont", 0.2);
                }
                Ok(vm)
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(e)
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

    /// Reads serial until `mark` appears after position `from` of the log (or the time runs out).
    pub fn wait_from(&mut self, from: usize, mark: &[u8], seconds: f64) -> bool {
        let end = Instant::now() + secs(seconds);
        loop {
            if contains(&self.log[from..], mark) {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
            let got = read_some(&mut self.serial);
            self.log.extend_from_slice(&got);
        }
    }

    pub fn log_len(&self) -> usize {
        self.log.len()
    }

    /// Reads whatever is pending on serial into the log.
    pub fn drain(&mut self) {
        let end = Instant::now() + secs(1.0);
        loop {
            let got = read_some(&mut self.serial);
            self.log.extend_from_slice(&got);
            if got.is_empty() || Instant::now() >= end {
                break;
            }
        }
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

    /// Types a line without waiting for anything.
    pub fn send(&mut self, line: &str) {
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

    /// The serial output after position `from` of the log.
    pub fn log_from(&self, from: usize) -> String {
        String::from_utf8_lossy(self.log.get(from..).unwrap_or_default()).replace('\r', "")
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

    /// Whether the QEMU process is still alive.
    pub fn running(&mut self) -> bool {
        self.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)))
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
