//! The `derptool drive` command line: options, then the steps one by one.

use super::*;

fn usage(msg: &str) -> i32 {
    eprintln!("drive: {msg}");
    eprintln!(
        "usage: derptool drive --work <dir> [--shots D] [--efi F] [--disk F] [--smp N] [--mem MiB] [--cpu M] [--sound WAV] [--gdb PORT] [--nvme4k] [--net] [--boot-disk] [--nic M] [--nic2 M] [--before CMD] [--qemu ARG] [--gpu virtio-vga|virtio-gpu-pci] [--pointer usb-mouse|usb-tablet] [--port P] step..."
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
                "nic2" => cfg.nic2 = Some(value),
                "before" => cfg.before.push(value),
                "qemu" => cfg.qemu.push(value),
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
    // where the output of the last step that did something begins (`new:` looks only there)
    let mut mark = 0;
    for step in &steps {
        if failed.is_some() {
            break;
        }
        let step_start = std::time::Instant::now();
        let (kind, value) = match step.split_once(':') {
            Some((k, v)) => (k, v),
            None => (step.as_str(), ""),
        };
        // a step that only looks (expect, new, shot, screen) or waits keeps the mark
        if !matches!(kind, "expect" | "new" | "wait" | "shot" | "screen") {
            vm.drain();
            mark = vm.log_len();
        }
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
            // like `expect`, but earlier output does not count
            "new" => {
                if !vm.wait_from(mark, value.as_bytes(), 20.0) {
                    failed = Some(format!("missing new output: {value}"));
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
    // from the start of the line that holds the first "DerpOS", so a message before the banner is whole
    let first = [text.find("DerpOS"), text.find("module needs")].into_iter().flatten().min();
    let start = if std::env::var_os("DRIVE_FULL_LOG").is_some() {
        0
    } else {
        first.map_or(0, |i| text[..i].rfind('\n').map_or(0, |n| n + 1))
    };
    println!("{}", &text[start..]);
    if kernel_crashed(&text) {
        failed = failed.or(Some("the kernel crashed".into()));
    }
    match &failed {
        Some(f) => println!("FAILED: {f}"),
        None => println!("OK"),
    }
    if failed.is_some() { 1 } else { 0 }
}

/// Did the kernel itself fail? A fault it cannot survive starts a line; a fault of a program is reported as
/// "program stopped: CPU exception ..." and the system goes on. Vector 3 (`int3`) returns.
fn kernel_crashed(log: &str) -> bool {
    log.contains("kernel panic")
        || log.lines().any(|l| l.strip_prefix("CPU exception ").is_some_and(|rest| !rest.starts_with("3,")))
}

#[cfg(test)]
mod tests {
    use super::kernel_crashed;

    #[test]
    fn a_program_fault_is_no_kernel_crash() {
        assert!(!kernel_crashed("program stopped: CPU exception 14, error 7\nCPU exception 3, error 0\n"));
        assert!(kernel_crashed("x\nCPU exception 14, error 2, RIP 1, CR2 2\nSystem halted.\n"));
        assert!(kernel_crashed("\nkernel panic: x\n"));
    }
}
