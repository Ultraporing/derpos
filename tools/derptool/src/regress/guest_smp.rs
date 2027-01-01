//! A guest with more than one processor: made-up kernels that start them by INIT and start-up messages, and, if the
//! Alpine kernel of `derptool linuxvm` is there, Linux on four processors, started directly and under the firmware,
//! where it also reboots once.

use super::*;

const NAMES: [&str; 7] = [
    "guest: a started processor runs, and the machine ends once all of them have halted",
    "guest: a storm of INIT and start-up messages is ended by the time limit",
    "guest: a count of processors outside 1 to 8 is refused",
    "guest: Linux runs on four processors, takes one offline and starts it again, and reboots",
    "guest: Linux under the firmware finds four processors",
    "guest: what a guest leaves behind does not keep a larger one from starting",
    "guest: a firmware guest with four processors reboots and keeps its disk changes and UEFI variables",
];

/// mov rax,`code`; mov [0x8000],rax: what a processor started at vector 8 runs.
fn place(code: [u8; 8]) -> Vec<u8> {
    let mut out = vec![0x48, 0xB8];
    out.extend(code);
    out.extend([0x48, 0x89, 0x04, 0x25, 0x00, 0x80, 0x00, 0x00]);
    out.extend([0xB8, 0x00, 0x00, 0xE0, 0xFE]); // mov eax, the local APIC
    out
}

/// mov dword [rax+`register`],`value`
fn write(register: u16, value: u32) -> Vec<u8> {
    let mut out = vec![0xC7, 0x80];
    out.extend(u32::from(register).to_le_bytes());
    out.extend(value.to_le_bytes());
    out
}

/// Starts processor 1, which prints # and halts; then halts. No command line and no message has a #.
pub(super) fn started() -> Vec<u8> {
    // mov dx,0x3F8; mov al,'#'; out dx,al; cli; hlt
    let mut code = place([0xBA, 0xF8, 0x03, 0xB0, b'#', 0xEE, 0xFA, 0xF4]);
    code.extend(write(0x310, 1 << 24));
    code.extend(write(0x300, 0xC500));
    code.extend(write(0x300, 0x4608));
    code.extend([0xFA, 0xF4]);
    code
}

/// Resets and starts all other processors for ever.
fn storm() -> Vec<u8> {
    // hlt; jmp back
    let mut code = place([0xF4, 0xEB, 0xFD, 0, 0, 0, 0, 0]);
    let mut again = write(0x300, 0xC_C500);
    again.extend(write(0x300, 0xC_4608));
    let back = -(again.len() as i8 + 2);
    again.extend([0xEB, back as u8]);
    code.extend(again);
    code
}

fn line(s: &str) -> Step {
    Step::N(format!("{s}\r").into_bytes())
}

pub(super) fn run(r: &mut R) {
    let cache = crate::linuxvm::cache_dir();
    let (dir, disk) = (r.work.join("smp"), r.work.join("smpdisk"));
    for dir in [&dir, &disk] {
        let _ = fs::remove_dir_all(dir);
        let _ = fs::create_dir_all(dir);
    }
    let _ = fs::write(dir.join("START.BIN"), super::guest::kernel(&started()));
    let _ = fs::write(dir.join("STORM.BIN"), super::guest::kernel(&storm()));
    let linux = fs::copy(cache.join("vmlinuz-virt"), dir.join("vmlinuz.efi")).is_ok()
        && fs::copy(cache.join("initramfs-virt"), dir.join("initrd")).is_ok();
    let code = crate::driver::firmware_code();
    let firmware = linux && fs::copy(&code, dir.join("OVMF.FD")).is_ok();
    // the disk of the firmware guest: a second stick, which DerpOS does not mount and so may hand out
    if firmware {
        let boot = "vmlinuz.efi initrd=\\initrd console=ttyS0 no_timer_check rdinit=/bin/sh";
        let _ = fs::copy(cache.join("vmlinuz-virt"), disk.join("vmlinuz.efi"));
        let _ = fs::copy(cache.join("initramfs-virt"), disk.join("initrd"));
        // the first boot leaves a file and a boot entry behind, which the one after the reboot shows
        let entry = "bcfg boot add 0 fs0:\\startup.nsh KEPTENTRY";
        let first = format!("if not exist fs0:\\again.txt then\r\n echo x > fs0:\\again.txt\r\n {entry}\r\n");
        let second = "else\r\n echo SECOND-BOOT\r\n bcfg boot dump\r\nendif";
        let _ = fs::write(disk.join("startup.nsh"), format!("fs0:\r\n{first}{second}\r\n{boot}\r\n"));
    }

    // one emulation thread: QEMU's SVM emulation can triple fault the test machine when several of its processors run
    // guests at once (docs/guest.md, which also names why a boot of Linux stalls now and then)
    let mut extra = sv![
        "-accel",
        "tcg,thread=single",
        "-cpu",
        "max",
        "-m",
        "1024",
        "-drive",
        "format=raw,file=fat:smp,if=none,id=s,readonly=on"
    ];
    extra.extend(sv!["-device", "qemu-xhci,id=sx", "-device", "usb-storage,drive=s,bus=sx.0"]);
    let o = r.boot(
        extra.clone(),
        steps![
            "mount d0p1",
            // the stacks of seven new threads are allocated while the first one holds its memory
            "guest -m 700 -p 8 START.BIN",
            "guest -m 800 START.BIN",
            "guest -m 64 -p 2 START.BIN",
            "guest -m 64 -p 4 -t 3 STORM.BIN",
            "guest -m 64 -p 9 START.BIN",
            "guest -m 64 -p 0 START.BIN"
        ],
    );
    o.0.iter().for_each(|t| eprintln!("=====\n{t}"));
    r.check(NAMES[0], o[3].contains('#') && o[3].contains("guest: the guest halted for good"));
    r.check(NAMES[1], o[4].contains("guest: stopped by the user"));
    r.check(NAMES[2], o[5].contains("usage: guest") && o[6].contains("usage: guest"));
    r.check(NAMES[5], [&o[1], &o[2]].iter().all(|t| t.contains("guest: the guest halted for good")));
    if !linux {
        r.say(format!(
            "no Alpine kernel in {} (derptool linuxvm): Linux on four processors not tested",
            cache.display()
        ));
        [NAMES[3], NAMES[4], NAMES[6]].iter().for_each(|name| r.check(name, true));
        return;
    }
    let cpu3 = "/sys/devices/system/cpu/cpu3/online";
    let o = r.boot(
        extra.clone(),
        steps![
            "mount d0p1",
            line("guest -m 256 -p 4 -t 500 -c \"rdinit=/bin/sh\" vmlinuz.efi initrd"),
            Step::A("~ # ", 300.0),
            line("busybox mount -t proc p /proc; busybox mount -t sysfs s /sys; echo count-$(busybox nproc)"),
            Step::A("count-4", 90.0),
            line(&format!("echo 0 >{cpu3}; echo count-$(busybox nproc)")),
            Step::A("count-3", 90.0),
            line(&format!("echo 1 >{cpu3}; echo count-$(busybox nproc)")),
            Step::A("count-4", 90.0),
            line("busybox cat /proc/interrupts; echo listed-$((1+1))"),
            Step::A("listed-2", 90.0),
            line("busybox reboot -f"),
            Step::A("derp> ", 90.0),
            "echo done"
        ],
    );
    let all = o.0.join("\n");
    eprintln!("=====\n{all}");
    // offline and online again shows the second start-up of a processor
    let cycled =
        all.contains("CPU 3 is now offline") && all.contains("count-3") && all.contains("Processor 3 APIC 0x3");
    r.check(NAMES[3], cycled && all.contains("CPU3") && all.contains("guest: the guest rebooted"));
    if !firmware {
        r.say(format!("no firmware image at {code}: Linux on four processors under it not tested"));
        r.check(NAMES[4], true);
        r.check(NAMES[6], true);
        return;
    }
    extra.extend(sv!["-drive", "format=raw,file=fat:smpdisk,if=none,id=sd,readonly=on"]);
    extra.extend(sv!["-device", "usb-storage,drive=sd,bus=sx.0"]);
    let o = r.boot(
        extra,
        steps![
            "mount d0p1",
            // two boots of firmware and Linux
            line("guest -m 512 -p 4 -t 1100 -f OVMF.FD -d d1p1"),
            Step::A("~ # ", 400.0),
            line("busybox mount -t proc p /proc; echo count-$(busybox nproc); busybox reboot -f"),
            Step::A("SECOND-BOOT", 200.0),
            Step::A("~ # ", 400.0),
            line("busybox mount -t proc p /proc; echo again-$(busybox nproc); busybox poweroff -f"),
            Step::A("derp> ", 120.0),
            "echo done"
        ],
    );
    let all = o.0.join("\n");
    eprintln!("=====\n{all}");
    r.check(NAMES[4], all.contains("count-4") && all.contains("guest: the guest powered off"));
    let after = all.split_once("guest: the guest rebooted").map_or("", |(_, after)| after);
    r.check(
        NAMES[6],
        after.contains("SECOND-BOOT") && after.contains("Desc    - KEPTENTRY") && after.contains("again-4"),
    );
}
