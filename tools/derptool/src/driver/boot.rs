//! The start of a test machine up to the first shell prompt. The UEFI firmware of a runner sometimes stops before it
//! loads the boot image: such a start is reported, its processor and device state is kept and it is tried once
//! more. A machine in which the image was started is never tried again, so a kernel that hangs still fails.
//!
//! On some hosted runners a virtio-gpu-pci machine stayed silent in the firmware and went on only when the monitor
//! asked for its registers (which takes every processor out of KVM once). So a silent start is asked early, the
//! processors at that moment are printed, and so is when each stage of the start was reached.

use super::*;

/// Where the state of a machine that did not reach the prompt is written, in the work directory.
pub const REPORT: &str = "boot-failure.txt";

const PROMPT: &[u8] = b"derp> ";

/// Silence on the serial line, before the first prompt, after which the monitor is asked for the registers. A good
/// start takes a few seconds in all.
const QUIET: f64 = 15.0;

/// The stages of a start: what the serial log shows when one is reached, and its name.
const STAGES: [(&str, &str); 4] = [
    ("BdsDxe: loading", "firmware loads the image"),
    ("BdsDxe: starting", "firmware starts the image"),
    ("Image base:", "kernel runs"),
    ("derp> ", "prompt"),
];

/// Which processor was where, from the monitor's `info registers -a`.
fn processors(registers: &str) -> String {
    let field = |line: &str, name: &str| line.split_whitespace().find(|w| w.starts_with(name)).map(str::to_string);
    let mut out = String::new();
    for line in registers.lines().map(str::trim) {
        if line.starts_with("CPU#") {
            out += &format!(" [{line}");
        } else if let Some(rip) = field(line, "RIP=").or_else(|| field(line, "EIP=")) {
            let halted = field(line, "HLT=").unwrap_or_default();
            out += &format!(" {rip} {halted}]");
        }
    }
    out
}

/// Waits for the first prompt; `false` when it did not come in time.
fn wait_prompt(vm: &mut Vm, seconds: f64) -> bool {
    let started = Instant::now();
    let mut reached: [Option<f64>; STAGES.len()] = [None; STAGES.len()];
    let (mut heard, mut quiet_since, mut asked) = (0, 0.0, false);
    let ready = loop {
        let ready = vm.wait_from(0, PROMPT, 0.5);
        let now = started.elapsed().as_secs_f64();
        let log = vm.log_text();
        for (at, (mark, _)) in reached.iter_mut().zip(STAGES) {
            if at.is_none() && log.contains(mark) {
                *at = Some(now);
            }
        }
        if ready || now >= seconds || !vm.running() {
            break ready;
        }
        if vm.log_len() != heard {
            (heard, quiet_since) = (vm.log_len(), now);
        } else if now - quiet_since >= QUIET {
            let registers = vm.monitor_output("info registers -a", 1.0);
            println!("::warning::no serial output for {QUIET} s at {now:.0} s of the start;{}", processors(&registers));
            (quiet_since, asked) = (now, true);
        }
    };
    if asked || !ready {
        let times: Vec<String> = reached
            .iter()
            .zip(STAGES)
            .map(|(at, (_, name))| match at {
                Some(at) => format!("{name} at {at:.1} s"),
                None => format!("{name}: not reached"),
            })
            .collect();
        println!("::warning::slow start: {}", times.join(", "));
    }
    ready
}

/// Whether the serial log shows that the firmware handed over to the boot image: the firmware says so itself, and the
/// kernel's first line covers a firmware that does not.
fn image_started(log: &str) -> bool {
    log.contains("BdsDxe: starting") || log.contains("Image base:")
}

/// What the monitor knows about a machine that hangs, and everything it sent over the serial line.
fn report(vm: &mut Vm, attempt: u32) {
    let mut text = format!("attempt {attempt}: no shell prompt\n");
    // the registers twice: a processor that moved in between runs in a loop, else it waits
    for command in ["info status", "info registers -a", "info registers -a", "info pci", "info virtio"] {
        let reply = vm.monitor_output(command, 1.0);
        text += &format!("\n== {command}\n{}\n", reply.replace('\r', ""));
    }
    vm.drain();
    text += &format!("\n== serial log\n{}\n", vm.log_text());
    let path = vm.work.join(REPORT);
    let before = if attempt > 1 { fs::read_to_string(&path).unwrap_or_default() } else { String::new() };
    match fs::write(&path, before + &text) {
        Ok(()) => eprintln!("drive: state of the machine written to {}", path.display()),
        Err(e) => eprintln!("drive: {}: {e}", path.display()),
    }
}

impl Vm {
    /// Starts a machine and waits for the first prompt; `false` when it did not come (the machine then still runs).
    pub fn boot(cfg: &VmConfig) -> Res<(Vm, bool)> {
        let _ = fs::remove_file(abs(&cfg.work).join(REPORT));
        let mut attempt = 1;
        loop {
            let mut vm = Vm::launch(cfg)?;
            if wait_prompt(&mut vm, 120.0) {
                return Ok((vm, true));
            }
            report(&mut vm, attempt);
            if attempt > 1 || !vm.running() || image_started(&vm.log_text()) {
                return Ok((vm, false));
            }
            // the `::warning::` form shows up on the run's page on GitHub
            println!("::warning::the firmware did not start the boot image; starting the machine once more");
            vm.kill();
            attempt += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{image_started, processors};

    #[test]
    fn the_processors_are_named_in_one_line() {
        let dump = "info registers -a\r\nCPU#0\r\nRAX=0 RBX=0\r\nRIP=00ff RFL=00000202 [---] CPL=0 HLT=1\r\n";
        assert_eq!(processors(dump), " [CPU#0 RIP=00ff HLT=1]");
    }

    #[test]
    fn only_a_start_that_stayed_in_the_firmware_is_tried_again() {
        assert!(!image_started(""));
        assert!(!image_started("\x1b[8;056;240t\x1b[2J"));
        assert!(!image_started("BdsDxe: loading Boot0002 \"UEFI Misc Device\""));
        assert!(image_started("BdsDxe: starting Boot0002 \"UEFI Misc Device\""));
        assert!(image_started("Image base: 0xffffff001c7d8000\n"));
    }
}
