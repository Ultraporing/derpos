//! Builds the programs of `userland/windows/c32` with Microsoft's 32 bit compiler, if this PC has one (#235). They hold
//! Microsoft's C runtime, so they are built for every run and never stored in the repository.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The newest folder of `dir` (versions compare as text: all have the same number of digits where they differ).
fn newest(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.join("ucrt").is_dir()).max()
}

struct Tools {
    compiler: PathBuf,
    include: String,
    lib: String,
}

fn tools() -> Option<Tools> {
    let programs = PathBuf::from(std::env::var_os("ProgramFiles(x86)")?);
    let find = programs.join(r"Microsoft Visual Studio\Installer\vswhere.exe");
    let component = "Microsoft.VisualStudio.Component.VC.Tools.x86.x64";
    let query = ["-products", "*", "-latest", "-requires", component, "-property", "installationPath"];
    let found = Command::new(find).args(query).output().ok()?;
    let studio = PathBuf::from(String::from_utf8_lossy(&found.stdout).trim());
    let version = std::fs::read_to_string(studio.join(r"VC\Auxiliary\Build\Microsoft.VCToolsVersion.default.txt"));
    let msvc = studio.join(r"VC\Tools\MSVC").join(version.ok()?.trim());
    let kit = programs.join(r"Windows Kits\10");
    let headers = newest(&kit.join("Include"))?;
    let libraries = kit.join("Lib").join(headers.file_name()?);
    let join = |paths: &[PathBuf]| paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(";");
    let compiler = msvc.join(r"bin\Hostx64\x86\cl.exe");
    let include = join(&[msvc.join("include"), headers.join("ucrt"), headers.join("um"), headers.join("shared")]);
    let lib = join(&[msvc.join(r"lib\x86"), libraries.join(r"ucrt\x86"), libraries.join(r"um\x86")]);
    compiler.is_file().then_some(Tools { compiler, include, lib })
}

pub fn available() -> bool {
    tools().is_some()
}

/// The programs: their source and what their file is called.
pub const PROGRAMS: [(&str, &str); 3] = [("c32.c", "Z32C.EXE"), ("c32eh.cpp", "Z32EH.EXE"), ("c32net.c", "Z32NET.EXE")];

/// Writes the program of `source` to `work`. None if there is no compiler; an error if there is one and it fails.
pub fn build(root: &Path, work: &Path, source: &str, name: &str) -> Option<Result<PathBuf, String>> {
    let tools = tools()?;
    let name = name.to_ascii_lowercase();
    let program = work.join(&name);
    let _ = std::fs::remove_file(&program);
    let built = Command::new(tools.compiler)
        .args(["-nologo", "-MT", "-O1", "-EHsc", "-D_CRT_SECURE_NO_WARNINGS"])
        .arg(format!("-Fo{}", program.with_extension("obj").display()))
        .arg(format!("-Fe{}", program.display()))
        .arg(root.join("userland").join("windows").join("c32").join(source))
        .envs([("INCLUDE", tools.include), ("LIB", tools.lib)])
        .envs([("TMP", work), ("TEMP", work)])
        .output();
    Some(match built {
        Ok(out) if out.status.success() => Ok(program),
        Ok(out) => Err(String::from_utf8_lossy(&out.stdout).into_owned()),
        Err(e) => Err(e.to_string()),
    })
}
