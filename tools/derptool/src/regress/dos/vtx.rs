//! The virtual machines on Intel VT-x: DerpOS booted in Bochs (`bochs.rs`), which emulates it, with the DOS test
//! programs of the other groups on a USB disk. Skipped where BOCHS_DIR names no Bochs.

use super::dpmi::{PROGRAMS, T30};
use super::dpmi_programs::T36;
use super::programs::*;
use super::*;
use crate::bochs::Bochs;

const CHECKS: [&str; 5] = [
    "VT-x: a guest runs on VMCS and EPT (vmtest) in Bochs",
    "VT-x: DOS programs run: services, timer and keyboard interrupts, VGA, XMS, EMS, EXEC, batch files",
    "VT-x: the DPMI host runs protected mode programs",
    "VT-x: the DOS guest cannot drop the host's cache (INVD ends it)",
    "VT-x: a 64-bit guest starts, does port I/O, and hostile ones end",
];

/// (name on the disk, code, what its output has).
const DOS: [(&str, &[u8], &str); 13] = [
    ("T1.COM", T1, "exit code 7"),
    ("T2.COM", T2, "Hello from FAT32!"),
    ("T3.COM", T3, "Timer ticks arrived"),
    ("T5.COM", T5, "VGA ok"),
    ("T7.COM", T7, "exit code 1\n"),
    ("T11.COM", T11, "exit code 127"),
    ("T13.COM", T13, "exit code 90"),
    ("T14.COM", T14, "exit code 4"),
    ("T15.COM", T15, "exit code 7"),
    ("T23.COM", T23, "exit code 5"),
    ("T26.COM", T26, "exit code 16"),
    ("T28.COM", T28, "exit code 33"),
    ("T21.COM", T21, "exit code 192"),
];

/// (made-up kernel of the `guest` group, what the output of running it has).
const LONG_MODE: [(&str, &[&str]); 9] = [
    ("HELLO.BIN", &["HISM", "guest: the guest rebooted"]),
    ("FAR.BIN", &["used memory it has not (0xc0000000"]),
    ("FAULT.BIN", &["reset the processor"]),
    ("HALT.BIN", &["halted for good"]),
    ("VMRUN.BIN", &["reset the processor"]),
    ("OUTS.BIN", &["OUT\n", "guest: the guest rebooted"]),
    ("OUTSPF.BIN", &["reset the processor"]),
    ("XMM.BIN", &["Z", "guest: the guest rebooted"]),
    ("AVX.BIN", &["Y\n", "reset the processor"]),
];

pub fn g_vtx(r: &mut R) {
    let Some(dir) = crate::bochs::dir() else {
        r.say("SKIP VT-x: no Bochs (set BOCHS_DIR to the folder of a Bochs with RELEASEX64_OVMF.fd)".into());
        return;
    };
    let image = r.work.join("vtx.img");
    let _ = fs::remove_file(&image);
    let mut files = vec![s_(&image)];
    let data: Vec<u8> = (1..=64).collect();
    let mut add = |name: &str, content: &[u8]| {
        let path = r.work.join(name.to_lowercase());
        let _ = fs::write(&path, content);
        files.push(format!("{name}={}", path.display()));
    };
    for (name, code, _) in DOS {
        add(name, code);
    }
    for (name, code, ..) in PROGRAMS {
        add(name, code);
    }
    let others: [(&str, &[u8]); 8] = [
        ("T4.COM", T4),
        ("T8.COM", T8),
        ("T25.COM", T25),
        ("T29.COM", T29),
        ("T30.COM", T30),
        ("T36.COM", T36),
        ("T37.DAT", &data),
        ("H.EXE", EXE1),
    ];
    for (name, code) in others {
        add(name, code);
    }
    add("HELLO.TXT", b"Hello from FAT32!\n");
    for (name, image) in crate::regress::guest::images() {
        add(name, &image);
    }
    r.tool_ok("mkdisk", &files);
    let efi = r.build.join("esp").join("EFI").join("BOOT").join("BOOTX64.EFI");
    let mut bochs = match Bochs::start(&dir, &r.work.join("bochs"), &efi, Some(&image), "corei7_haswell_4770", 1) {
        Ok(bochs) => bochs,
        Err(e) => {
            r.say(e);
            CHECKS.iter().for_each(|name| r.check(name, false));
            return;
        }
    };
    let virt = bochs.cmd("virt");
    let vmtest = bochs.cmd("vmtest") + &bochs.cmd("vmtest");
    r.check(
        CHECKS[0],
        virt.contains("Intel VT-x: yes")
            && virt.contains("virtual machines: yes")
            && vmtest.matches("vmtest: OK").count() == 2,
    );

    bochs.cmd("mount d0p1 -w");
    let mut failed = Vec::new();
    for (name, _, wanted) in DOS {
        let output = bochs.cmd(&format!("dos {name}"));
        if !output.contains(wanted) {
            failed.push(output);
        }
    }
    // a key press reaches the program's own INT 9
    let from = bochs.mark();
    bochs.send(b"dos T4.COM\r");
    bochs.until(from, "T4.COM", 30.0);
    std::thread::sleep(std::time::Duration::from_secs(1));
    bochs.send(b"a");
    if !bochs.until(from, "exit code 30", 30.0) {
        failed.push(bochs.text(from));
    }
    bochs.cmd("echo done");
    // a timer of 140 Hz, faster than the host looks: without an IRET exit the ticks are caught up at end of interrupt
    let fast = bochs.cmd("dos T8.COM");
    if !["16", "17", "18"].iter().any(|n| fast.contains(&format!("exit code {n}\n"))) {
        failed.push(fast);
    }
    bochs.cmd("write T.BAT @echo off\\nH.EXE\\nif errorlevel 7 echo level-seven\\n");
    let batch = bochs.cmd("dos T.BAT");
    if !batch.contains("level-seven") {
        failed.push(batch);
    }
    r.check(CHECKS[1], failed.is_empty());
    failed.into_iter().for_each(|output| r.say(output));

    let mut failed = Vec::new();
    for (name, wanted) in [("T25.COM", 9), ("T30.COM", 11)].into_iter().chain(PROGRAMS.iter().map(|p| (p.0, p.2))) {
        let output = bochs.cmd(&format!("dos -p {name}"));
        if !output.contains(&format!("exit code {wanted}")) {
            failed.push(output);
        }
    }
    r.check(CHECKS[2], failed.is_empty());
    failed.into_iter().for_each(|output| r.say(output));

    let invd = bochs.cmd("dos T29.COM");
    r.check(CHECKS[3], invd.contains("the guest stopped") && !invd.contains("exit code 5"));

    let mut failed = Vec::new();
    for (name, wanted) in LONG_MODE {
        let output = bochs.cmd(&format!("guest -m 64 {name}"));
        if !wanted.iter().all(|w| output.contains(w)) {
            failed.push(output);
        }
    }
    r.check(CHECKS[4], failed.is_empty());
    failed.into_iter().for_each(|output| r.say(output));
}
