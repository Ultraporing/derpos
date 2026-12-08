//! With the feature `linux-drivers`: compiles the C modules (lx/*.c) into objects the kernel embeds and loads.
//! Needs clang; `DERP_CLANG` names it if it is not on the PATH.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=lx");
    println!("cargo:rerun-if-env-changed=DERP_CLANG");
    if std::env::var_os("CARGO_FEATURE_LINUX_DRIVERS").is_none() {
        return;
    }
    let clang = std::env::var("DERP_CLANG").unwrap_or_else(|_| String::from("clang"));
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_default());
    let flags = "--target=x86_64-linux-gnu -c -O2 -ffreestanding -fno-pic -mcmodel=large -mno-red-zone \
                 -fno-asynchronous-unwind-tables -fno-stack-protector -fno-common -Wall -Werror";
    let status = Command::new(&clang)
        .args(flags.split_whitespace())
        .args(["lx/hello.c", "-o"])
        .arg(out.join("hello.o"))
        .status();
    assert!(status.is_ok_and(|s| s.success()), "clang ({clang}) could not build the modules");
}
