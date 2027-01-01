//! DOS programs in a real mode guest (`dos` command, kernel/src/vm/dos).

mod dpmi;
mod dpmi_programs;
mod images;
mod net;
mod net_programs;
mod programs;
mod sb_programs;
mod sound;
mod vtx;

use super::*;
pub use dpmi::g_dos_dpmi;
use images::floppy_image;
pub use images::iso_image;
pub use net::g_dos_net;
use programs::*;
pub use sound::g_dos_sound;
pub use vtx::g_vtx;

/// Did `virt` say that no guest can run here? (A boot that never answered is a failure, not a reason to skip.)
fn no_vm(virt: &str) -> bool {
    virt.contains("virtual machines: no")
}

pub fn g_dos(r: &mut R) {
    let (exe1, ne) = (r.work.join("h.exe"), r.work.join("w16.exe"));
    let _ = fs::write(&exe1, EXE1);
    let _ = fs::write(&ne, ne_exe());
    let (t28, t29) = (r.work.join("t28.com"), r.work.join("t29.com"));
    let _ = fs::write(&t28, T28);
    let _ = fs::write(&t29, T29);
    let (t47, t48) = (r.work.join("t47.com"), r.work.join("t48.com"));
    let _ = fs::write(&t47, T47);
    let _ = fs::write(&t48, T48);
    let hlt = r.work.join("HLT.COM");
    let _ = fs::write(&hlt, HLT);
    let (t1, t2, hello) = (r.work.join("t1.com"), r.work.join("t2.com"), r.work.join("hello.txt"));
    let _ = fs::write(&t1, T1);
    let _ = fs::write(&t2, T2);
    let (t3, t4) = (r.work.join("t3.com"), r.work.join("t4.com"));
    let _ = fs::write(&t3, T3);
    let _ = fs::write(&t4, T4);
    let t5 = r.work.join("t5.com");
    let _ = fs::write(&t5, T5);
    let t7 = r.work.join("t7.com");
    let _ = fs::write(&t7, T7);
    let t10 = r.work.join("t10.com");
    let _ = fs::write(&t10, T10);
    let t11 = r.work.join("t11.com");
    let _ = fs::write(&t11, T11);
    let t12 = r.work.join("t12.com");
    let _ = fs::write(&t12, T12);
    let t13 = r.work.join("t13.com");
    let _ = fs::write(&t13, T13);
    let t14 = r.work.join("t14.com");
    let _ = fs::write(&t14, T14);
    let t15 = r.work.join("t15.com");
    let _ = fs::write(&t15, T15);
    let t16 = r.work.join("t16.com");
    let _ = fs::write(&t16, T16);
    let t17 = r.work.join("t17.com");
    let _ = fs::write(&t17, T17);
    let t18 = r.work.join("t18.com");
    let _ = fs::write(&t18, T18);
    let t19 = r.work.join("t19.com");
    let _ = fs::write(&t19, T19);
    let t21 = r.work.join("t21.com");
    let _ = fs::write(&t21, T21);
    let t23 = r.work.join("t23.com");
    let _ = fs::write(&t23, T23);
    let t24 = r.work.join("t24.com");
    let _ = fs::write(&t24, T24);
    let t25 = r.work.join("t25.com");
    let _ = fs::write(&t25, T25);
    let t26 = r.work.join("t26.com");
    let _ = fs::write(&t26, T26);
    let t8 = r.work.join("t8.com");
    let _ = fs::write(&t8, T8);
    let _ = fs::write(&hello, "Hello from FAT32!\n");
    let image = r.work.join("dos.img");
    let _ = fs::remove_file(&image);
    r.tool_ok(
        "mkdisk",
        &[
            s_(&image),
            format!("T1.COM={}", t1.display()),
            format!("T2.COM={}", t2.display()),
            format!("T3.COM={}", t3.display()),
            format!("T4.COM={}", t4.display()),
            format!("T5.COM={}", t5.display()),
            format!("T7.COM={}", t7.display()),
            format!("T8.COM={}", t8.display()),
            format!("T10.COM={}", t10.display()),
            format!("T11.COM={}", t11.display()),
            format!("T12.COM={}", t12.display()),
            format!("T13.COM={}", t13.display()),
            format!("T14.COM={}", t14.display()),
            format!("T15.COM={}", t15.display()),
            format!("T16.COM={}", t16.display()),
            format!("T17.COM={}", t17.display()),
            format!("T18.COM={}", t18.display()),
            format!("T19.COM={}", t19.display()),
            format!("T21.COM={}", t21.display()),
            format!("T23.COM={}", t23.display()),
            format!("T24.COM={}", t24.display()),
            format!("T25.COM={}", t25.display()),
            format!("T26.COM={}", t26.display()),
            format!("HELLO.TXT={}", hello.display()),
            format!("T28.COM={}", t28.display()),
            format!("T29.COM={}", t29.display()),
            format!("HLT.COM={}", hlt.display()),
            format!("T47.COM={}", t47.display()),
            format!("T48.COM={}", t48.display()),
            format!("H.EXE={}", exe1.display()),
            format!("W16.EXE={}", ne.display()),
        ],
    );
    let _ = fs::write(r.work.join("floppy.img"), floppy_image(b"HELLO   COM", T1));
    let _ = fs::write(r.work.join("iso.img"), iso_image(b"Hello from ISO 9660\n"));
    let mut disk = r.ide("dos.img", false);
    disk.extend(r.ide_n("floppy.img", "f", 2, true));
    disk.extend(r.ide_n("iso.img", "i", 3, true));
    disk.extend(sv!["-cpu", "max"]);
    let o = r.boot(
        disk.clone(),
        steps![
            "virt",
            "mount d0p1",
            "dos T1.COM",
            "dos T2.COM",
            "dos NOPE.COM",
            "dos T3.COM",
            Step::N(b"dos T4.COM\r".to_vec()),
            Step::W(2.0),
            Step::N(b"a".to_vec()),
            Step::U("exit code 30", 20.0),
            "echo done",
            "dos T5.COM",
            "dos T7.COM",
            "dos T8.COM",
            "umount",
            "mount d0p1 -w",
            "dos T10.COM",
            "dos T11.COM",
            Step::N(b"dos T12.COM\r".to_vec()),
            Step::W(2.0),
            Step::N(b"a".to_vec()),
            Step::U("OK", 20.0),
            "echo text-done",
            "dos T13.COM",
            "dos T14.COM",
            "dos T15.COM",
            "dos T18.COM",
            "ls SUB",
            "umount",
            "mount d1p1",
            "cat HELLO.COM",
            "mount d0p1",
            "dos -a d1p1 T16.COM",
            "dos -a d1p1 T17.COM",
            "mount d2p1",
            "cat HELLO.TXT",
            "mount d0p1",
            "dos -d d2p1 T19.COM",
            "dos T21.COM",
            "dos T23.COM",
            "dos -p T24.COM",
            "dos T24.COM",
            "dos -p T25.COM",
            "dos T26.COM",
            "dos T28.COM",
            "dos T29.COM",
            "dos HLT.COM",
            "dos T48.COM"
        ],
    );
    // without AMD-V or VT-x (the host's QEMU does not offer it) there is nothing to run
    let skip = no_vm(&o[0]);
    r.check(
        "DOS: INT 21h prints text and ends with an exit code",
        skip || o[2].contains("Hello from DOS") && o[2].contains("exit code 7"),
    );
    r.check("DOS: a file is read through INT 21h", skip || o[3].contains("Hello from FAT32!"));
    r.check("DOS: a missing program is reported", skip || o[4].contains("NOPE.COM"));
    r.check(
        "DOS: timer interrupts reach a hooked INT 8 and wake a halted program",
        skip || o[5].contains("Timer ticks arrived"),
    );
    r.check("DOS: mode 13h is entered, drawn into and left again", skip || o[7].contains("VGA ok"));
    r.check("DOS: unchained VGA memory keeps four planes apart", skip || o[8].contains("exit code 1"));
    r.check(
        "DOS: a timer faster than the host tick (140 Hz) is delivered in full",
        skip || ["16", "17", "18"].iter().any(|n| o[9].contains(&format!("exit code {n}"))),
    );
    r.check("DOS: a file is created, written, closed and read back", skip || o[12].contains("HELLO"));
    r.check("DOS: an XMS driver reports the extended memory", skip || o[13].contains("exit code 127"));
    r.check("DOS: text written straight to the screen memory is shown and kept as text", skip || o[14].contains("OK"));
    r.check(
        "DOS: expanded memory pages are mapped into the window and keep their contents",
        skip || o[15].contains("exit code 90"),
    );
    r.check("DOS: the rarer INT 21h functions answer (free disk space)", skip || o[16].contains("exit code 4"));
    r.check(
        "DOS: EXEC starts a program and returns its exit code to the parent",
        skip || (o[17].contains("Hello from DOS") && o[17].contains("exit code 7")),
    );
    r.check(
        "DOS: a FAT12 floppy image without partition table mounts and its file reads",
        o[22].contains("Hello from DOS"),
    );
    r.check(
        "DOS: drive A: gives a program the files of a floppy image",
        o[24].contains(&format!("exit code {}", T1[0])),
    );
    r.check("DOS: INT 13h reads sectors of the floppy (boot sector jump)", o[25].contains("exit code 235"));
    r.check(
        "DOS: directories: mkdir, chdir, a file created in it, the current directory reported",
        o[18].contains("exit code 83") && o[19].to_uppercase().contains("X.TXT"),
    );
    r.check(
        "ISO 9660: an image without partition table mounts and its file reads",
        o[27].contains("Hello from ISO 9660"),
    );
    // a USB CD-ROM drive (2048 byte blocks, SCSI MMC): the disc mounts and its file reads
    let cd =
        r.boot(r.usb_cd(&r.work.join("iso.img").to_string_lossy()), steps!["lsblk", "mount d0p1", "cat HELLO.TXT"]);
    r.check("USB: a CD-ROM drive with 2048 byte blocks mounts as ISO 9660", cd[2].contains("Hello from ISO 9660"));
    r.check("DOS: drive D: and MSCDEX give a program the files of a CD image", o[29].contains("exit code 73"));
    r.check("DOS: an AdLib card is detected through its timer", o[30].contains("exit code 192"));
    r.check("DOS: a Sound Blaster DMA block ends with its interrupt", o[31].contains("exit code 5"));
    r.check(
        "DOS: a Sound Blaster 16 plays a 16-bit stereo block on DMA 5 and reports it",
        o[35].contains("exit code 16"),
    );
    r.check("DOS: a read behind the end of a file reads nothing", skip || o[36].contains("exit code 33"));
    r.check(
        "DOS: a program that halts without a hooked interrupt is ended",
        skip || o[38].contains("nothing will wake it"),
    );
    r.check(
        "DOS: the guest cannot drop the host's cache (INVD)",
        skip || (o[37].contains("the guest stopped") && !o[37].contains("exit code 5")),
    );
    r.check(
        "DOS: the DPMI host switches a program to protected mode, serves INT 21h and INT 31h",
        o[32].contains("DPMI ok") && o[32].contains("exit code 7") && o[33].contains("exit code 3"),
    );
    r.check(
        "DOS: DPMI gives DOS memory and runs a real mode INT 21h call for the program",
        o[34].contains("OK") && o[34].contains("exit code 9"),
    );
    r.check("DOS: a key press reaches a hooked INT 9 as scan code 30", skip || o[6].contains("exit code 30"));
    // typed keys reach the program through the keyboard, so this one runs alone
    let keys = r.boot(
        disk.clone(),
        steps![
            "virt",
            "mount d0p1",
            Step::N(b"dos T47.COM\r".to_vec()),
            Step::U("ready1", 30.0),
            Step::M("sendkey shift-a".into()),
            Step::U("ready2", 30.0),
            Step::M("sendkey shift 2000".into()),
            Step::U("exit code", 30.0),
            "echo keys-done"
        ],
    );
    let keys = keys.0.concat();
    r.check(
        "DOS: the BIOS keyboard buffer, grey keys through INT 21h, shift flags and INT 15h waiting",
        skip || keys.contains("exit code 47"),
    );
    r.check("DOS: a VGA is detected and the CGA modes take pixels", skip || o[39].contains("exit code 48"));
    // a batch file: variables, the exit code of a program as ERRORLEVEL, a call with parameters, and `run` finds it too
    let o = r.boot(
        disk,
        steps![
            "virt",
            "mount d0p1 -w",
            "write TEST.BAT @echo off\\nset W=batch\\necho hello %W% %1\\nT1.COM\\nif errorlevel 7 echo level-seven\\nif not errorlevel 8 echo not-eight\\nfor %%f in (a b) do echo item %%f\\n",
            "write -a TEST.BAT call :s x\\ngoto :eof\\n:s\\necho sub %1\\n",
            "mount d0p1",
            "dos TEST.BAT first",
            "run TEST.BAT second",
            "run T1.COM",
            "run H.EXE",
            "run W16.EXE"
        ],
    );
    let skip = no_vm(&o[0]);
    r.check(
        "DOS: a batch file sets variables, takes parameters, runs a program, tests ERRORLEVEL, loops and calls",
        skip || ["hello batch first", "Hello from DOS", "level-seven", "not-eight", "item a", "item b", "sub x"]
            .iter()
            .all(|t| o[5].contains(t)),
    );
    r.check("DOS: run starts a batch file through the DOS machine", skip || o[6].contains("hello batch second"));
    r.check(
        "DOS: run starts a .COM and an MZ .EXE of DOS in the DOS machine",
        skip || (o[7].contains("Hello from DOS") && o[8].contains("Hello from DOS") && o[8].contains("exit code 7")),
    );
    r.check(
        "DOS: run refuses a damaged 16-bit Windows program (NE) and says so",
        skip || (o[9].contains("NE file") && !o[9].contains("Hello")),
    );
}

/// A graphics program on the desktop gets a window and ends with a key typed into it.
pub fn g_gui_dos(r: &mut R) {
    let t6 = r.work.join("t6.com");
    let _ = fs::write(&t6, T6);
    let t9 = r.work.join("t9.com");
    let _ = fs::write(&t9, T9);
    let image = r.work.join("dosgui.img");
    let _ = fs::remove_file(&image);
    r.tool_ok("mkdisk", &[s_(&image), format!("T6.COM={}", t6.display()), format!("T9.COM={}", t9.display())]);
    let (ok, _) = r.gui_with(
        "gui-dos",
        Some(&image),
        &["--cpu", "max"],
        &[
            "cmd:mount d0p1",
            "type:gui trace",
            // every step waits for the line that says the desktop is ready for the next one, however busy the host is
            "expect:gui: terminal 1 opened",
            "type:dos T6.COM",
            "expect:gui: program window 1 opened",
            "key:a",
            "expect:gui: program window 1 closed",
            "type:echo after-dos",
            "expect:\nafter-dos",
            // T9 stays in the terminal window (text mode with the mouse)
            "type:dos T9.COM",
            "expect:gui: a DOS program reads the mouse",
            "move:300,300",
            "move:400,380",
            "expect:exit code 11",
            "type:echo mouse-ok",
            "expect:\nmouse-ok",
            // the text console hands the mouse to the program in front, too (the trace stays on)
            "key:ctrl-alt-q",
            "expect:back in text mode",
            "type:dos T9.COM",
            "new:gui: a DOS program reads the mouse",
            "mon:mouse_move 20 20",
            "new:exit code 11",
        ],
    );
    r.check("desktop: a DOS graphics program gets a window, keys and the mouse", ok);
}
