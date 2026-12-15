//! With the feature `linux-drivers`: takes the Linux modules the kernel embeds from `DERP_LX_MODULES` (default:
//! where `derptool lxbuild` puts them). They are built on Linux by lx/build.sh. `DERP_LX_BUILTIN` (comma separated
//! names, default all) limits which drivers are embedded; the others can come from the boot volume (`lx/disk.rs`).
//! `DERP_DRIVER_KEY` names the public key that signed driver sets must have (default `lx/driver-key.bin`; without
//! one, no set from disk is loaded), `DERP_DRIVER_MIN_SERIAL` the lowest serial of a set that is accepted.

use std::path::PathBuf;

const DRIVERS: [&str; 4] = ["e1000", "e1000e", "igb", "igc"];

/// A DLL of DerpOS's own (`source` is a crate without dependencies), which the loader serves to Windows programs.
fn user_dll(source: &str, name: &str, entry: &str) {
    println!("cargo:rerun-if-changed=../{source}/src");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_default()).join(format!("{name}.dll"));
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let mut command = std::process::Command::new(rustc);
    command.args(["--edition", "2024", "--target", "x86_64-pc-windows-msvc", "--crate-type", "cdylib"]);
    command.args(["--crate-name", name, "-C", "panic=abort", "-C", "opt-level=s", "-C", "debuginfo=0"]);
    command.args(["-C", "linker=rust-lld", "-C", entry, "-C", "link-arg=/NODEFAULTLIB"]);
    command.args(["-C", "link-arg=/DYNAMICBASE", "-o"]).arg(out).arg(format!("../{source}/src/lib.rs"));
    let built = command.status().is_ok_and(|s| s.success());
    assert!(built, "cannot build {name}.dll (needs: rustup target add x86_64-pc-windows-msvc)");
}

fn main() {
    user_dll("user-shlwapi", "shlwapi", "link-arg=/ENTRY:DllMain");
    user_dll("user-winbase", "derpbase", "link-arg=/NOENTRY");
    for name in ["DERP_LX_MODULES", "DERP_LX_BUILTIN", "DERP_DRIVER_KEY", "DERP_DRIVER_MIN_SERIAL"] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    if std::env::var_os("CARGO_FEATURE_LINUX_DRIVERS").is_none() {
        return;
    }
    let from = std::env::var("DERP_LX_MODULES").unwrap_or_else(|_| String::from("../.scratch/lxbuild/out"));
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_default());
    for name in ["emul.ko", "probe.ko", "e1000.ko", "e1000e.ko", "igb.ko", "igc.ko"] {
        let module = PathBuf::from(&from).join(name);
        println!("cargo:rerun-if-changed={}", module.display());
        let copied = std::fs::copy(&module, out.join(name));
        assert!(copied.is_ok(), "{} is missing: run `derptool lxbuild` (or lx/build.sh)", module.display());
    }
    let builtin = std::env::var("DERP_LX_BUILTIN").unwrap_or_else(|_| DRIVERS.join(","));
    let mut list = String::from("pub static BUILTIN: &[&[u8]] = &[\n");
    for name in builtin.split(',').filter(|n| !n.is_empty()) {
        assert!(DRIVERS.contains(&name), "DERP_LX_BUILTIN: unknown driver {name}");
        list += &format!("    include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{name}.ko\")),\n");
    }
    list += "];\n";
    let key = std::env::var("DERP_DRIVER_KEY").unwrap_or_else(|_| String::from("lx/driver-key.bin"));
    println!("cargo:rerun-if-changed={key}");
    let key = std::fs::read(&key).unwrap_or_default();
    std::fs::write(out.join("driver-key.bin"), key).expect("cannot write the key");
    list += "pub static DRIVER_KEY: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/driver-key.bin\"));\n";
    let serial: u64 = std::env::var("DERP_DRIVER_MIN_SERIAL").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
    list += &format!("pub const MIN_SERIAL: u64 = {serial};\n");
    std::fs::write(out.join("lx_builtin.rs"), list).expect("cannot write the module list");
}
