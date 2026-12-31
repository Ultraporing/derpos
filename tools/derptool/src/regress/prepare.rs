//! The programs and the demo stick (user.img) that many groups use, made once before the groups start.

use super::*;

/// A WAV file for the sound test: 0.4 s of 800 Hz at 22050 Hz, mono, 16 bit.
fn tone_wav() -> Vec<u8> {
    let frames = (22050.0 * 0.4) as usize;
    let mut pcm = Vec::new();
    for i in 0..frames {
        let v = (12000.0 * (2.0 * std::f64::consts::PI * 800.0 * i as f64 / 22050.0).sin()) as i16;
        pcm.extend(v.to_le_bytes());
    }
    let mut w = b"RIFF".to_vec();
    w.extend((36 + pcm.len() as u32).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend(22050u32.to_le_bytes());
    w.extend((22050u32 * 2).to_le_bytes());
    w.extend(2u16.to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend((pcm.len() as u32).to_le_bytes());
    w.extend(pcm);
    w
}

/// Where the i386 program's standard library is, if rustup did not install it: DERP_I686_SYSROOT names an unpacked
/// `rust-std-i686-unknown-linux-musl` (a path without spaces).
fn libc32_env() -> Vec<(&'static str, String)> {
    let sysroot = std::env::var("DERP_I686_SYSROOT").ok().filter(|p| !p.is_empty());
    let flags = sysroot.map(|p| ("CARGO_TARGET_I686_UNKNOWN_LINUX_MUSL_RUSTFLAGS", format!("--sysroot={p}")));
    flags.into_iter().collect()
}

/// Builds the guest programs (the cargo builds run side by side).
fn build_guests(root: &Path, tmp: &Path, nopie_dir: &Path) {
    let flags = "-C target-feature=+crt-static -C relocation-model=static -C linker=rust-lld -C link-self-contained=yes -C link-arg=-no-pie";
    std::thread::scope(|s| {
        s.spawn(|| cargo_build(root, tmp, "userland/linux/std", &[]));
        s.spawn(|| cargo_build(root, tmp, "userland/libc32", &libc32_env()));
        s.spawn(|| cargo_build(root, tmp, "userland/derpos/template", &[]));
        s.spawn(|| {
            let env = [("CARGO_TARGET_DIR", s_(nopie_dir)), ("RUSTFLAGS", flags.to_string())];
            cargo_build(root, tmp, "userland/linux/std", &env)
        });
        s.spawn(|| cargo_build(root, tmp, "userland/windows/win", &[]));
        s.spawn(|| cargo_build(root, tmp, "userland/windows/winstd", &[]));
        s.spawn(|| cargo_build(root, tmp, "userland/windows/windll", &[]));
    });
}

/// The native program marked with the ABI version after the newest one (the mark: name `DerpOS`, then the version).
fn newer_abi(mut program: Vec<u8>) -> Option<Vec<u8>> {
    let at = program.windows(8).position(|w| w == b"DerpOS\0\0")? + 8;
    program.get_mut(at..at + 4)?.copy_from_slice(&2u32.to_le_bytes());
    Some(program)
}

/// Builds the guest programs and makes the demo stick (user.img) in the shared work dir.
pub fn prepare_programs(root: &Path, tmp: &Path, work: &Path, udisk: &Path) {
    let nopie_dir = work.join("nopie");
    build_guests(root, tmp, &nopie_dir);
    let linux = |dir: &Path| dir.join("x86_64-unknown-linux-musl").join("release").join("hello-std");
    let windows =
        |dir: &str, exe: &str| root.join(dir).join("target").join("x86_64-pc-windows-msvc").join("release").join(exe);
    let demo = root.join("userland/linux/demo/target").join("x86_64-unknown-none").join("release").join("demo");
    let musl = linux(&root.join("userland/linux/std").join("target"));
    let native = root.join("userland/derpos/template/target/x86_64-unknown-none/release/derptest");
    let newer = work.join("newabi.elf");
    let data = fs::read(&native).ok().and_then(newer_abi);
    let data = data.unwrap_or_else(|| fatal("the native template program has no DerpOS mark"));
    fs::write(&newer, data).unwrap_or_else(|e| fatal(&format!("newabi.elf: {e}")));
    let nopie = linux(&nopie_dir);
    let libc32 = root.join("userland/libc32/target").join("i686-unknown-linux-musl").join("release").join("libc32");
    let winexe = windows("userland/windows/win", "hello-win.exe");
    let winstd = root.join("userland/windows/winstd").join("target").join("release").join("hello-winstd.exe");
    // the same program with a 96 MiB longer image (#84), and one with an image no program may have
    let grown = |extra: u32, name: &str| {
        let file = work.join(name);
        let data = fs::read(&winstd).ok().and_then(|d| super::bigimage::grow(&d, extra));
        fs::write(&file, data.unwrap_or_else(|| fatal("cannot make a big image")))
            .unwrap_or_else(|e| fatal(&format!("{name}: {e}")));
        file
    };
    let (big, bigger) = (grown(96 << 20, "big.exe"), grown(2100 << 20, "bigger.exe"));
    let forged_tls = work.join("tlsforged.exe");
    let data = fs::read(&winstd).ok().and_then(|d| super::tlsforged::forge(&d));
    let data = data.unwrap_or_else(|| fatal("cannot make the program with a forged TLS index"));
    fs::write(&forged_tls, data).unwrap_or_else(|e| fatal(&format!("tlsforged.exe: {e}")));
    let testdll = windows("userland/windows/windll", "testdll.dll");
    let (broken, partner) = (work.join("zbroken.dll"), work.join("zbrpeer.dll"));
    let pair = fs::read(&testdll).ok().and_then(|d| super::brokendll::pair(&d));
    let pair = pair.unwrap_or_else(|| fatal("cannot make the broken DLLs"));
    fs::write(&broken, pair.0).unwrap_or_else(|e| fatal(&format!("zbroken.dll: {e}")));
    fs::write(&partner, pair.1).unwrap_or_else(|e| fatal(&format!("zbrpeer.dll: {e}")));
    let (dynamic, linker) = crate::elf32::dynamic::images();
    let (dynamic_file, linker_file) = (work.join("x86dyn.elf"), work.join("x86ld.so"));
    fs::write(&dynamic_file, dynamic).unwrap_or_else(|e| fatal(&format!("cannot write x86dyn.elf: {e}")));
    fs::write(&linker_file, linker).unwrap_or_else(|e| fatal(&format!("cannot write x86ld.so: {e}")));
    let i386 = work.join("x86.elf");
    fs::write(&i386, crate::elf32::image()).unwrap_or_else(|e| fatal(&format!("cannot write x86.elf: {e}")));
    let mut ne: Vec<String> = [
        ("ZNE16.EXE", crate::ne16::program()),
        ("ZNEGP.EXE", crate::ne16::over_limit()),
        ("ZNEKS.EXE", crate::ne16::kernel_selector()),
        ("ZNEINT.EXE", crate::ne16::own_interrupt()),
        ("ZNEBAD.EXE", crate::ne16::chain_loop()),
        ("ZNEIMP.EXE", crate::ne16::unknown_import()),
        ("ZNECRT.EXE", crate::ne16::startup()),
        ("ZNEUAF.EXE", crate::ne16::use_after_free()),
        ("ZNEWIN.EXE", crate::ne16::window()),
        ("ZNEFMT.EXE", crate::ne16::formats()),
        ("ZNERES.EXE", crate::ne16::damaged_resources()),
        ("ZNECODE.EXE", crate::ne16::code_write()),
        ("ZNEDLG.EXE", crate::ne16::dialog()),
        ("ZNERSC.EXE", crate::ne16::loaded()),
        ("ZNEMDL.EXE", crate::ne16::modeless()),
        ("Z32.EXE", crate::pe32::program()),
        ("Z32UNK.EXE", crate::pe32::unknown_import()),
        ("Z32FLT.EXE", crate::pe32::fault()),
        ("Z32BAD.EXE", crate::pe32::broken()),
        ("Z32LIB.DLL", crate::pe32::library()),
        ("Z32DLL.EXE", crate::pe32::library_user()),
        ("Z32NO.DLL", crate::pe32::failing_dll()),
        ("Z32NO.EXE", crate::pe32::failing_program()),
        ("Z32TDL.DLL", crate::pe32::thread_library()),
        ("Z32THR.EXE", crate::pe32::threads()),
        ("Z32THF.EXE", crate::pe32::thread_fault()),
        ("Z32LST.EXE", crate::pe32::last_thread()),
        ("Z32PRK.EXE", crate::pe32::stopped_threads()),
        ("Z32PLG.DLL", crate::pe32::plugin()),
        ("Z32DEP.DLL", crate::pe32::dependency()),
        ("Z32LOAD.EXE", crate::pe32::loader()),
        ("Z32WAIT.DLL", crate::pe32::waiting()),
        ("Z32FLG.EXE", crate::pe32::flags()),
        ("Z32WIN.EXE", crate::pe32::window()),
        ("Z32DLG.EXE", crate::pe32::dialogs()),
        ("Z32SEH.EXE", crate::pe32::exceptions()),
        ("Z32SEHL.EXE", crate::pe32::looping_handlers()),
        ("Z32SEHR.EXE", crate::pe32::raising_handler()),
        ("Z32RAI.DLL", crate::pe32::raising_library()),
        ("Z32RAT.DLL", crate::pe32::raising_callback_library()),
    ]
    .into_iter()
    .map(|(name, bytes)| {
        let file = work.join(name);
        fs::write(&file, bytes).unwrap_or_else(|e| fatal(&format!("{name}: {e}")));
        format!("{name}={}", file.display())
    })
    .collect();
    for (source, name) in crate::c32::PROGRAMS {
        if let Some(built) = crate::c32::build(root, work, source, name) {
            let program = built.unwrap_or_else(|e| fatal(&format!("cl.exe does not build {source}: {e}")));
            ne.push(format!("{name}={}", program.display()));
        }
    }
    let directsound = crate::dstest::build(root, work).unwrap_or_else(|e| fatal(&format!("cannot build dstest: {e}")));
    for (name, program) in ["DSTEST.EXE", "DSTEST32.EXE"].iter().zip(&directsound) {
        ne.push(format!("{name}={}", program.display()));
    }
    let children = crate::children::build(root, work).unwrap_or_else(|e| fatal(&format!("cannot build children: {e}")));
    for (name, program) in ["ZCHILD64.EXE", "ZCHILD32.EXE"].iter().zip(&children) {
        ne.push(format!("{name}={}", program.display()));
    }
    let controls = crate::controls::build(root, work).unwrap_or_else(|e| fatal(&format!("cannot build controls: {e}")));
    for (name, program) in ["ZCTL64.EXE", "ZCTL32.EXE"].iter().zip(&controls) {
        ne.push(format!("{name}={}", program.display()));
    }
    let (bad, bad_interpreter) = (work.join("xbad.elf"), work.join("xbadld.so"));
    fs::write(&bad, crate::badelf::program()).unwrap_or_else(|e| fatal(&format!("cannot write xbad.elf: {e}")));
    fs::write(&bad_interpreter, crate::badelf::interpreter())
        .unwrap_or_else(|e| fatal(&format!("cannot write xbadld.so: {e}")));
    let tone = work.join("tone.wav");
    fs::write(&tone, tone_wav()).unwrap_or_else(|e| fatal(&format!("cannot write tone.wav: {e}")));
    let _ = fs::remove_file(udisk);
    let _ = fs::write(work.join("s.sh"), "# a test script\nset WHO=world\n\necho hello $WHO\necho ${WHO}wide | rev\n");
    let _ = fs::write(work.join("r.sh"), "source R.SH\n");
    let exe = std::env::current_exe().unwrap_or_else(|_| fatal("cannot find derptool itself"));
    let out = command(&exe, tmp)
        .arg("mkdisk")
        .args([
            s_(udisk),
            format!("DEMO.ELF={}", demo.display()),
            format!("MUSL.ELF={}", musl.display()),
            format!("DERPTEST.ELF={}", native.display()),
            format!("NEWABI.ELF={}", newer.display()),
            format!("NOPIE.ELF={}", nopie.display()),
            format!("X86.ELF={}", i386.display()),
            format!("X86DYN.ELF={}", dynamic_file.display()),
            format!("X86LD.SO={}", linker_file.display()),
            format!("XLIBC.ELF={}", libc32.display()),
            format!("XBAD.ELF={}", bad.display()),
            format!("XBADLD.SO={}", bad_interpreter.display()),
            format!("TONE.WAV={}", tone.display()),
            format!("WIN.EXE={}", winexe.display()),
            format!("WINSTD.EXE={}", winstd.display()),
            format!("ZBIG.EXE={}", big.display()),
            format!("ZBIGGER.EXE={}", bigger.display()),
            format!("ZTLSIDX.EXE={}", forged_tls.display()),
            format!("TESTDLL.DLL={}", testdll.display()),
            format!("OTHER.DLL={}", testdll.display()),
            format!("ZBROKEN.DLL={}", broken.display()),
            format!("ZBRPEER.DLL={}", partner.display()),
            format!("NTUSER.HIV={}", root.join("tools").join("fixtures").join("derptest.hiv").display()),
            format!("ZSXS.MAN={}", root.join("tools").join("fixtures").join("sxs.manifest").display()),
            format!("S.SH={}", work.join("s.sh").display()),
            format!("R.SH={}", work.join("r.sh").display()),
        ])
        .args(&ne)
        .output()
        .unwrap_or_else(|e| fatal(&format!("cannot run mkdisk: {e}")));
    if !out.status.success() {
        fatal(&format!("mkdisk failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    make_script_disk(root, tmp, work, &musl);
    super::hostile::make_hostile_disk(tmp, work);
}
