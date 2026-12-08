//! With the feature `linux-drivers`: takes the Linux modules the kernel embeds from `DERP_LX_MODULES` (default:
//! where `derptool lxbuild` puts them). They are built on Linux by lx/build.sh.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=DERP_LX_MODULES");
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
}
