//! Builds `userland/windows/dstest`, the DirectSound program, for 64 and 32 bit: a program without a standard
//! library, so that the compiler alone builds it. The 32 bit one needs the i686 Windows target the kernel needs.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Writes `dstest64.exe` and `dstest32.exe` to `work` and returns them.
pub fn build(root: &Path, work: &Path) -> Result<[PathBuf; 2], String> {
    build_alone(root, work, "dstest", "start")
}

/// The program `userland/windows/<program>/src/main.rs` with the entry point `entry`, for both sizes.
pub fn build_alone(root: &Path, work: &Path, program: &str, entry: &str) -> Result<[PathBuf; 2], String> {
    let source = root.join("userland").join("windows").join(program).join("src").join("main.rs");
    let sysroot = std::env::var("DERP_I686_WIN_SYSROOT").ok().filter(|p| !p.is_empty());
    let one = |name: &str, target: &str, sysroot: Option<&str>| {
        let out = work.join(name);
        let _ = std::fs::remove_file(&out);
        let mut command = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
        command.args(["--edition", "2024", "--target", target, "--crate-name", program, "-C", "panic=abort"]);
        // link time optimization drops the parts of libcore that would want a C runtime
        command.args(["-C", "opt-level=s", "-C", "lto=fat", "-C", "debuginfo=0", "-C", "linker=rust-lld"]);
        command.args(sysroot.iter().map(|path| format!("--sysroot={path}")));
        for link in [format!("/ENTRY:{entry}").as_str(), "/SUBSYSTEM:CONSOLE", "/NODEFAULTLIB"] {
            command.arg("-C").arg(format!("link-arg={link}"));
        }
        let built = command.arg("-o").arg(&out).arg(&source).env("TMP", work).env("TEMP", work).output();
        match built {
            Ok(done) if done.status.success() => Ok(out),
            Ok(done) => Err(String::from_utf8_lossy(&done.stderr).into_owned()),
            Err(e) => Err(e.to_string()),
        }
    };
    let wide = one(&format!("{program}64.exe"), "x86_64-pc-windows-msvc", None)?;
    Ok([wide, one(&format!("{program}32.exe"), "i686-pc-windows-msvc", sysroot.as_deref())?])
}
