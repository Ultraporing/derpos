//! Builds `userland/windows/dstest`, the DirectSound program, for 64 and 32 bit: a program without a standard
//! library, so that the compiler alone builds it. The 32 bit one needs the i686 Windows target the kernel needs.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Writes `dstest64.exe` and `dstest32.exe` to `work` and returns them.
pub fn build(root: &Path, work: &Path) -> Result<[PathBuf; 2], String> {
    let source = root.join("userland").join("windows").join("dstest").join("src").join("main.rs");
    let sysroot = std::env::var("DERP_I686_WIN_SYSROOT").ok().filter(|p| !p.is_empty());
    let one = |name: &str, target: &str, sysroot: Option<&str>| {
        let program = work.join(name);
        let _ = std::fs::remove_file(&program);
        let mut command = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
        command.args(["--edition", "2024", "--target", target, "--crate-name", "dstest", "-C", "panic=abort"]);
        command.args(["-C", "opt-level=s", "-C", "debuginfo=0", "-C", "linker=rust-lld"]);
        command.args(sysroot.iter().map(|path| format!("--sysroot={path}")));
        for link in ["/ENTRY:start", "/SUBSYSTEM:CONSOLE", "/NODEFAULTLIB"] {
            command.arg("-C").arg(format!("link-arg={link}"));
        }
        let built = command.arg("-o").arg(&program).arg(&source).env("TMP", work).env("TEMP", work).output();
        match built {
            Ok(out) if out.status.success() => Ok(program),
            Ok(out) => Err(String::from_utf8_lossy(&out.stderr).into_owned()),
            Err(e) => Err(e.to_string()),
        }
    };
    let wide = one("dstest64.exe", "x86_64-pc-windows-msvc", None)?;
    Ok([wide, one("dstest32.exe", "i686-pc-windows-msvc", sysroot.as_deref())?])
}
