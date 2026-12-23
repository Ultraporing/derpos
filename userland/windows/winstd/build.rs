//! `other.dll` is loaded when its first function is called, by the delay-load helper of the MSVC runtime. The C++ file
//! is compiled twice, for the two kinds of exception tables Microsoft's compiler writes.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Microsoft's C++ compiler of the newest Visual Studio, which the linker of this program comes from as well.
fn compiler() -> PathBuf {
    let programs = std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| String::from(r"C:\Program Files (x86)"));
    let find = Path::new(&programs).join(r"Microsoft Visual Studio\Installer\vswhere.exe");
    let tools = "Microsoft.VisualStudio.Component.VC.Tools.x86.x64";
    let query = ["-products", "*", "-latest", "-requires", tools, "-property", "installationPath"];
    let found = Command::new(&find).args(query).output().expect("vswhere.exe of Visual Studio does not run");
    let studio = PathBuf::from(String::from_utf8_lossy(&found.stdout).trim());
    let version = studio.join(r"VC\Auxiliary\Build\Microsoft.VCToolsVersion.default.txt");
    let version = std::fs::read_to_string(&version).expect("Visual Studio without C++ tools");
    studio.join(r"VC\Tools\MSVC").join(version.trim()).join(r"bin\Hostx64\x64\cl.exe")
}

include!("resources.rs");

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=resources.rs");
    let resources = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("winstd.res");
    write_resources(&resources);
    println!("cargo:rustc-link-arg-bins={}", resources.display());
    println!("cargo:rerun-if-changed=src/cxx.cpp");
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:other.dll");
    println!("cargo:rustc-link-arg-bins=delayimp.lib");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    // the source includes no header, so that the compiler needs none of the paths of a developer prompt
    for (name, tables) in [("cxx3", "-d2FH4-"), ("cxx4", "-d2FH4")] {
        let object = out.join(name).with_extension("obj");
        let built = Command::new(compiler())
            .args(["-nologo", "-c", "-O1", "-GS-", "-EHsc", "-std:c++17", tables, &format!("-DRUN={name}")])
            .arg(format!("-Fo{}", object.display()))
            .arg("src/cxx.cpp")
            .env("TMP", &out)
            .env("TEMP", &out)
            .status();
        assert!(built.is_ok_and(|s| s.success()), "cl.exe does not compile src/cxx.cpp");
        println!("cargo:rustc-link-arg-bins={}", object.display());
    }
}
