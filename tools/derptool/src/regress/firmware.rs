//! `firmware` (#323): a local TLS server stands in for linux-firmware and serves the files of the manifest's test
//! group, which QEMU's teaching device `edu` wants. Firmware goes to the volume the system started from, so the test
//! boots from a writable stick; a second disk holds the CA certificate and a copy as an installed Linux would.

use super::login::Steps;
use super::net::{Tls, tls_setup};
use super::*;

/// The bytes `kernel/firmware/derptest.txt` names.
fn files() -> (String, String) {
    let firmware = "DerpOS firmware test file\n".repeat(40);
    (firmware, String::from("DerpOS test licence: these bytes are for tests of the firmware loader only.\n"))
}

/// One folder of the server: whole answers, as `openssl s_server -HTTP` sends them.
fn serve(root: &Path, folder: &str, firmware: &str, licence: &str) {
    let page = |body: &str| format!("HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len());
    let at = root.join(folder);
    let _ = fs::create_dir_all(at.join("derptest"));
    let _ = fs::create_dir_all(at.join("LICENSES"));
    let _ = fs::write(at.join("derptest").join("hello.bin"), page(firmware));
    let _ = fs::write(at.join("LICENSES").join("LICENCE.derptest"), page(licence));
}

pub fn g_firmware(r: &mut R) {
    let Some(tls) = tls_setup(r) else { return r.say("SKIP firmware (no openssl)".to_string()) };
    let (firmware, licence) = files();
    let root = r.work.join("tls");
    serve(&root, "fw", &firmware, &licence);
    // the same size with other bytes, a longer answer, and a licence that is not the pinned one
    serve(&root, "bad", &firmware.replace("test", "TEST"), &licence);
    serve(&root, "big", &(firmware.clone() + "more"), &licence);
    serve(&root, "lic", &firmware, &licence.replace("tests", "TESTS"));
    // a server with the licence alone: the firmware has to come from the disk
    serve(&root, "only", &firmware, &licence);
    let _ = fs::remove_file(root.join("only").join("derptest").join("hello.bin"));

    let (stick, data) = disks(r, &tls, &firmware);
    let mut extra = r.ide_n(&data, "d0", 0, false);
    extra.extend(sv![
        // TLS needs the hardware random number generator
        "-cpu",
        "max",
        "-drive",
        format!("format=raw,file={stick},if=none,id=d1"),
        "-device",
        "ide-hd,drive=d1,bus=ide.2,bootindex=0",
        "-netdev",
        "user,id=n0",
        "-device",
        "e1000,netdev=n0",
        "-device",
        "edu"
    ]);
    run(r, extra, &tls, &firmware);
}

/// The stick the system starts from, and the other disk.
fn disks(r: &mut R, tls: &Tls, firmware: &str) -> (String, String) {
    let (stick, data) = ("fw-boot.img".to_string(), "fw-data.img".to_string());
    let hello = r.work.join("hello.bin");
    let _ = fs::write(&hello, firmware);
    let efi = r.build.join("esp").join("EFI").join("BOOT").join("BOOTX64.EFI");
    for name in [&stick, &data] {
        let _ = fs::remove_file(r.work.join(name));
    }
    r.tool_ok("mkdisk", &[s_(&r.work.join(&stick)), format!("K.EFI={}", efi.display())]);
    let ca = format!("CA.DER={}", tls.ca.display());
    let musl = project_root().join("userland/linux/std/target/x86_64-unknown-linux-musl/release/hello-std");
    let files = [ca, format!("HELLO.BIN={}", hello.display()), format!("MUSL.ELF={}", musl.display())];
    r.tool_ok("mkdisk", &[&[s_(&r.work.join(&data))][..], &files].concat());
    let made = r.boot(
        r.ide(&stick, false),
        steps!["mount d0p1 -w", "mkdir EFI", "mkdir EFI/BOOT", "cp K.EFI EFI/BOOT/BOOTX64.EFI", "ls EFI/BOOT"],
    );
    if !made[4].contains("BOOTX64.EFI") {
        r.say(format!("making the boot stick failed: {:?}", made[4]));
    }
    (stick, data)
}

fn run(r: &mut R, extra: Vec<String>, tls: &Tls, firmware: &str) {
    // takes the connection and never answers
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| fatal("cannot start the silent server"));
    let silent = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    std::thread::spawn(move || {
        let _open: Vec<_> = listener.incoming().flatten().take(4).collect();
        sleep(std::time::Duration::from_secs(300));
    });
    const ASK: &str = "Type yes to accept these terms and load the files: ";
    let url = |folder: &str| format!("set FIRMWARE_URL=test.derpos@10.0.2.2:{}/{folder}", tls.port);
    let sha = sha_hex(firmware.as_bytes());
    let mut s = Steps::default();
    s.c("ntp auto off");
    s.c("dhcp");
    let wanted = s.c("firmware");
    let all = s.c("firmware list");
    s.c(&url("fw"));
    let untrusted = s.c("firmware get derptest");
    let unknown = s.c("firmware get ../../etc");
    s.c("mount d0p1 -w");
    s.c("trust CA.DER");
    s.c("mkdir derptest");
    s.c("cp HELLO.BIN derptest/hello.bin");
    let refused = s.typed("firmware get derptest", &[(ASK, "no")]);
    let after_no = s.c("firmware");
    let scripted = s.c("firmware get derptest | cat");
    let got = s.typed("firmware get derptest", &[(ASK, "yes")]);
    let installed = s.c("firmware");
    s.c("umount");
    s.c("mount d1p1 -w");
    let stored = s.c("sha256 firmware/derptest/hello.bin");
    let record = s.c("cat firmware/derptest.accepted");
    s.c("write -o 0 firmware/derptest/hello.bin XXXX");
    s.c("umount");
    s.c(&url("bad"));
    let bad = s.typed("firmware get derptest", &[(ASK, "yes")]);
    s.c("echo -");
    s.c(&url("big"));
    let big = s.typed("firmware get derptest", &[(ASK, "yes")]);
    s.c("echo -");
    s.c(&url("lic"));
    let other_licence = s.c("firmware get derptest");
    s.c(&url("fw"));
    let again = s.typed("firmware get derptest", &[(ASK, "yes")]);
    s.c("mount d1p1");
    let repaired = s.c("sha256 firmware/derptest/hello.bin");
    s.c("umount");
    let shown = s.c("firmware licence derptest");
    let removed = s.c("firmware remove derptest");
    s.c("mount d1p1");
    let gone = s.c("ls");
    s.c("umount");
    // the licence from the server, the firmware from the other disk
    s.c("mount d0p1");
    s.c(&url("only"));
    let local = s.typed("firmware get derptest /", &[(ASK, "yes")]);
    s.c("echo -");
    s.c("set FIRMWARE_URL=test.derpos@10.0.2.2:1/fw");
    let offline = s.c("firmware get derptest");
    // what was typed before the question is no answer to it
    s.c(&url("fw"));
    s.c("umount");
    s.c("firmware remove derptest");
    s.list.push(Step::N(b"firmware get derptest\ryes\r".to_vec()));
    s.list.extend([Step::A(ASK, 30.0), Step::N(b"no\r".to_vec()), Step::U("derp> ", 30.0)]);
    let ahead = s.c("echo -");
    let full = s.c("firmware get nouveau");
    // Ctrl+C while the server says nothing
    s.c(&format!("set FIRMWARE_URL=test.derpos@10.0.2.2:{silent}/fw"));
    s.list.extend([Step::N(b"firmware get derptest\r".to_vec()), Step::W(3.0), Step::N(vec![3])]);
    s.list.push(Step::U("derp> ", 40.0));
    let stopped = s.c("echo -");
    s.c("mount d0p1 -w");
    let program = s.c("run musl.elf firmware");
    let folders = s.c("ls");
    s.c("umount");
    let selftest = s.c("selftest");
    let folder_only = s.c("firmware get nvidia");
    let o = r.boot(extra, s.list);

    r.check(
        "firmware: NVIDIA's own files come only from a folder the user makes",
        has_all(&o[folder_only], &["only from a folder", "lxbuild nvidia-firmware"]),
    );
    r.check(
        "firmware: the device that wants some is listed, nothing else, nothing installed",
        o[wanted].contains("derptest") && o[wanted].contains("not installed") && !o[wanted].contains("amdgpu"),
    );
    r.check(
        "firmware: all groups are listed with their size",
        has_all(&o[all], &["r8169", "tg3", "amdgpu", "i915", "xe", "nouveau", "nvidia", "MiB"]),
    );
    r.check(
        "firmware: an untrusted server and an unknown name give nothing",
        o[untrusted].contains("not signed by a trusted authority") && o[unknown].contains("no firmware"),
    );
    r.check(
        "firmware: the licence is shown first; no, or a pipe, loads nothing",
        has_all(&o[after_no], &["DerpOS test licence", "not accepted, nothing installed", "not installed"])
            && o[refused] == o[after_no]
            && o[scripted].contains("has to be accepted"),
    );
    r.check(
        "firmware: after yes the files and the acceptance are on the boot volume",
        o[installed].contains("derptest installed: 1 files")
            && o[installed].contains("present, not verified")
            && o[got] == o[installed]
            && o[stored].contains(&sha)
            && has_all(&o[record], &["derpos-firmware-accepted 1", "group derptest", "licence LICENSES/", "time "]),
    );
    r.check(
        "firmware: another file of the same size, a longer one and another licence are refused",
        o[bad].contains("size or SHA-256 differ")
            && o[big].contains("size or SHA-256 differ")
            && o[other_licence].contains("size or SHA-256 differ")
            && !o[other_licence].contains(ASK),
    );
    r.check(
        "firmware: a changed file on the disk is loaded again",
        o[repaired].contains(&sha) && o[again].contains("installed"),
    );
    r.check(
        "firmware: the licence can be read again, remove takes everything away",
        o[shown].contains("DerpOS test licence")
            && o[removed].contains("removed (1 files)")
            && !o[gone].to_lowercase().contains("firmware"),
    );
    r.check("firmware: from a folder of another disk, after the same question", o[local].contains("installed"));
    r.check(
        "firmware: without the server nothing happens but a message",
        o[offline].contains("firmware: ") && !o[offline].contains(ASK) && !o[offline].contains("installed"),
    );
    r.check(
        "firmware: an answer typed before the question does not count",
        o[ahead].contains("not accepted, nothing installed") && !o[ahead].contains("installed: 1 files"),
    );
    r.check(
        "firmware: a set the boot volume cannot hold is refused before the question",
        o[full].contains("not enough room") && !o[full].contains(ASK),
    );
    r.check("firmware: Ctrl+C stops a download", o[stopped].contains("firmware: stopped"));
    r.check(
        "firmware: a program cannot make, move or forge the firmware folder",
        o[program].contains("firmware folder is closed") && !o[folders].to_lowercase().contains("firmware"),
    );
    r.check("firmware: manifest self test", o[selftest].contains(" passed") && !o[selftest].contains("FAIL"));
}
