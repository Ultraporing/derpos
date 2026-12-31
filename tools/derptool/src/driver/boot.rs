//! The start of a test machine up to the first shell prompt. The UEFI firmware of a runner sometimes stops before it
//! loads the boot image: such a start is reported, its processor and device state is kept and it is tried once
//! more. A machine in which the image was started is never tried again, so a kernel that hangs still fails.

use super::*;

/// Where the state of a machine that did not reach the prompt is written, in the work directory.
pub const REPORT: &str = "boot-failure.txt";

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
            if vm.until(b"derp> ", 120.0) {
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
    use super::image_started;

    #[test]
    fn only_a_start_that_stayed_in_the_firmware_is_tried_again() {
        assert!(!image_started(""));
        assert!(!image_started("\x1b[8;056;240t\x1b[2J"));
        assert!(!image_started("BdsDxe: loading Boot0002 \"UEFI Misc Device\""));
        assert!(image_started("BdsDxe: starting Boot0002 \"UEFI Misc Device\""));
        assert!(image_started("Image base: 0xffffff001c7d8000\n"));
    }
}
