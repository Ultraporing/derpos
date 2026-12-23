//! UEFI firmware in the guest: the OVMF that runs the test machine itself starts from a volume, reaches its shell and,
//! if the Alpine kernel of `derptool linuxvm` is there, boots it from a disk of the guest. A second run on the
//! desktop with `-g` lets the firmware set up a picture (ramfb) that Linux takes over.

use super::*;

const NAMES: [&str; 5] = [
    "guest: firmware (OVMF) starts at the reset vector, finds the disk and runs its shell script",
    "guest: Linux boots under the firmware and finds the ACPI tables of its table loader",
    "guest: something that is no firmware image and -f with a kernel are refused",
    "guest: the firmware keeps boot entries in memory",
    "guest: -f with -g has a picture that Linux takes over, with PS/2 keyboard and mouse in the ACPI tables",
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
    let entry = "bcfg boot add 0 fs0:\\startup.nsh DERPENTRY\r\nbcfg boot dump";
    let script = |last: &str| format!("fs0:\r\necho SCRIPT-RAN\r\n{entry}\r\n{last}\r\n");
    let _ = fs::write(disk.join("startup.nsh"), script(last));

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
    let o = r.boot(extra.clone(), steps);
    let all = o.0.join("\n");
    r.check(
        NAMES[0],
        all.contains("UEFI Interactive Shell")
            && all.contains("SCRIPT-RAN")
            && all.contains("guest: the guest powered off"),
    );
    r.check(NAMES[1], !linux || all.contains("ACPI: RSDP") && all.contains("(v02 DERPOS)") && all.contains("sum 42"));
    r.check(NAMES[2], o[1].contains("not a firmware image") && o[2].contains("usage: guest"));
    r.check(NAMES[3], all.contains("Desc    - DERPENTRY"));
    if !linux {
        r.say(format!("no Alpine kernel in {} (derptool linuxvm): Linux under firmware not tested", cache.display()));
        r.check(NAMES[4], true);
        return;
    }
    // the desktop's keys reach the guest's keyboard only, so a script in a second RAM disk reports over the serial port
    if append_script(&disk.join("initrd"), "show", SHOW).is_err() {
        r.check(NAMES[4], false);
        return;
    }
    let shell = "vmlinuz.efi initrd=\\initrd console=ttyS0 no_timer_check rdinit=/show";
    let _ = fs::write(disk.join("startup.nsh"), script(shell));
    let steps = steps![
        line("gui"),
        Step::W(5.0),
        line("mount d0p1"),
        Step::W(3.0),
        line("guest -m 512 -t 600 -g -f OVMF.FD -d d1p1"),
        Step::A("the guest powered off", 500.0),
        Step::W(3.0),
        Step::M("sendkey ctrl-alt-q".into()),
        Step::W(5.0),
        "echo done"
    ];
    let all = r.boot(extra, steps).0.join("\n");
    // Linux makes this device only if the firmware handed it a picture
    r.check(NAMES[4], all.contains("simple-framebuffer.0") && all.contains("[PNP0303:KBD,PNP0f13:MOU]"));
}

/// The script that looks at the picture from inside Linux, and what it found of keyboard and mouse.
const SHOW: &str = "#!/bin/sh
busybox mount -t sysfs s /sys
busybox ls /sys/bus/platform/devices
busybox dmesg | busybox grep PNP0303
busybox poweroff -f
";

/// Appends to the RAM disk an archive (cpio "newc", which Linux unpacks after the first) with one executable file.
fn append_script(initrd: &std::path::Path, name: &str, text: &str) -> std::io::Result<()> {
    let mut image = fs::read(initrd)?;
    image.resize(image.len().next_multiple_of(4), 0);
    for (name, mode, data) in [(name, 0o100755, text.as_bytes()), ("TRAILER!!!", 0, &[])] {
        // magic, inode, mode, uid, gid, links, time, size, four device numbers, name length, checksum
        let fields = [1, mode, 0, 0, 1, 0, data.len(), 0, 0, 0, 0, name.len() + 1, 0];
        image.extend_from_slice(b"070701");
        fields.iter().for_each(|f| image.extend_from_slice(format!("{f:08X}").as_bytes()));
        image.extend_from_slice(name.as_bytes());
        image.push(0);
        image.resize(image.len().next_multiple_of(4), 0);
        image.extend_from_slice(data);
        image.resize(image.len().next_multiple_of(4), 0);
    }
    fs::write(initrd, image)
}
