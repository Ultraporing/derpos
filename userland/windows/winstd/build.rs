//! `other.dll` is loaded when its first function is called, by the delay-load helper of the MSVC runtime.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:other.dll");
    println!("cargo:rustc-link-arg-bins=delayimp.lib");
}
