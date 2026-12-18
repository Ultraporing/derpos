//! `derptool doom [out.exe]`: builds the Doom port in `userland/doom` as a Windows program with clang, without any
//! Microsoft headers or libraries. Clang is taken from `LLVM_BIN` or the PATH.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

fn tool(name: &str) -> PathBuf {
    env::var_os("LLVM_BIN").map_or_else(|| PathBuf::from(name), |dir| Path::new(&dir).join(name))
}

fn run(command: &mut Command) -> Result<(), String> {
    let status = command.status().map_err(|e| format!("{command:?}: {e} (set LLVM_BIN to clang's bin folder)"))?;
    status.success().then_some(()).ok_or_else(|| format!("failed: {command:?}"))
}

fn sources(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut found: Vec<PathBuf> =
        entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "c")).collect();
    found.sort();
    Ok(found)
}

pub fn build(root: &Path, out: &Path) -> Result<(), String> {
    let doom = root.join("userland/doom");
    let work = doom.join("target");
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let mut objects = Vec::new();
    for source in sources(&doom.join("id"))?.into_iter().chain(sources(&doom.join("port"))?) {
        let object = work.join(source.file_stem().ok_or("no name")?).with_extension("obj");
        run(Command::new(tool("clang"))
            .args(["--target=x86_64-pc-windows-msvc", "-c", "-O2", "-std=gnu89", "-ffreestanding", "-nostdlibinc"])
            .args([
                "-fno-builtin",
                "-fno-strict-aliasing",
                "-fwrapv",
                "-mno-stack-arg-probe",
                "-w",
                "-DNORMALUNIX",
                "-include",
                "stdlib.h",
            ])
            .arg("-I")
            .arg(doom.join("include"))
            .arg("-I")
            .arg(doom.join("id"))
            .arg(&source)
            .arg("-o")
            .arg(&object))?;
        objects.push(object);
    }
    for dll in ["kernel32", "user32", "gdi32"] {
        let library = work.join(format!("{dll}.lib"));
        run(Command::new(tool("llvm-dlltool"))
            .args(["-m", "i386:x86-64", "-d"])
            .arg(doom.join("port").join(format!("{dll}.def")))
            .arg("-l")
            .arg(&library))?;
        objects.push(library);
    }
    run(Command::new(tool("lld-link"))
        .args(["/entry:start", "/subsystem:windows", "/nodefaultlib", "/stack:1048576"])
        .arg(format!("/out:{}", out.display()))
        .args(&objects))?;
    println!("built {}", out.display());
    Ok(())
}
