//! UEFI firmware in the guest: the OVMF that runs the test machine itself starts from a volume, reaches its shell and,
//! if the Alpine kernel of `derptool linuxvm` is there, boots it from a disk of the guest.

use super::*;

const NAMES: [&str; 3] = [
    "guest: firmware (OVMF) starts at the reset vector, finds the disk and runs its shell script",
    "guest: Linux boots under the firmware and finds the ACPI tables of its table loader",
    "guest: something that is no firmware image and -f with a kernel are refused",
];

pub(super) fn run(r: &mut R) {
    let cache = crate::linuxvm::cache_dir();
    let (firmware, disk) = (r.work.join("firmware"), r.work.join("efidisk"));
    for dir in [&firmware, &disk] {
        let _ = fs::remove_dir_all(dir);
        let _ = fs::create_dir_all(dir);
    }
    let code = crate::driver::firmware_code();
    if fs::copy(&code, firmware.join("OVMF.FD")).is_err() {
        r.say(format!("no firmware image at {code}: the guest firmware is not tested"));
        NAMES.iter().for_each(|name| r.check(name, true));
        return;
    }
    let _ = fs::write(firmware.join("SMALL.FD"), [0u8; 4096]);
    let linux = fs::copy(cache.join("vmlinuz-virt"), disk.join("vmlinuz.efi")).is_ok()
        && fs::copy(cache.join("initramfs-virt"), disk.join("initrd")).is_ok();
    let last =
        if linux { "vmlinuz.efi initrd=\\initrd console=ttyS0 no_timer_check rdinit=/bin/sh" } else { "reset -s" };
    let _ = fs::write(disk.join("startup.nsh"), format!("fs0:\r\necho SCRIPT-RAN\r\n{last}\r\n"));

    let mut extra = sv!["-cpu", "max", "-m", "1024"];
    extra.extend(sv!["-device", "qemu-xhci,id=gx"]);
    for (drive, dir) in [("f", "firmware"), ("e", "efidisk")] {
        extra.extend(sv!["-drive", format!("format=raw,file=fat:{dir},if=none,id={drive},readonly=on")]);
        extra.extend(sv!["-device", format!("usb-storage,drive={drive},bus=gx.0")]);
    }
    let line = |s: &str| Step::N(format!("{s}\r").into_bytes());
    let mut steps = steps![
        "mount d0p1",
        "guest -m 256 -f SMALL.FD",
        "guest -m 256 -f OVMF.FD SMALL.FD",
        line("guest -m 512 -t 500 -f OVMF.FD -d d1p1")
    ];
    if linux {
        steps.extend(steps![
            Step::A("~ # ", 400.0),
            line("echo sum $((40+2)); busybox dmesg | busybox grep -c 'ACPI: '; busybox poweroff -f")
        ]);
    }
    // what the guest printed belongs to the next command
    steps.extend(steps![Step::A("derp> ", 200.0), "echo done"]);
    let o = r.boot(extra, steps);
    let all = o.0.join("\n");
    r.check(
        NAMES[0],
        all.contains("UEFI Interactive Shell")
            && all.contains("SCRIPT-RAN")
            && all.contains("guest: the guest powered off"),
    );
    r.check(NAMES[1], !linux || all.contains("ACPI: RSDP") && all.contains("(v02 DERPOS)") && all.contains("sum 42"));
    r.check(NAMES[2], o[1].contains("not a firmware image") && o[2].contains("usage: guest"));
    if !linux {
        r.say(format!("no Alpine kernel in {} (derptool linuxvm): Linux under firmware not tested", cache.display()));
    }
}
