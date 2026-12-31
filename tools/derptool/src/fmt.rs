//! `derptool fmt [--check] [--staged] [--install-hook] [paths...]`: formats the Rust code of the repository with
//! rustfmt and the `rustfmt.toml` in the repository root.
//!
//! Without paths it covers the kernel, the user programs and the tools. `--check` changes nothing and fails when a
//! file is not formatted. `--staged` looks only at the files staged in git; without `--check` it formats them and stages
//! the result again (a file that also has unstaged changes is refused, so nothing unstaged slips into the commit).
//! `--install-hook` writes `.git/hooks/pre-commit`, which runs `derptool fmt --staged`, so every commit is formatted.
//! rustfmt is taken from the environment variable RUSTFMT, or from the PATH (rustup component add rustfmt).

use std::path::{Path, PathBuf};
use std::process::Command;

/// Code directories, relative to the repository root.
const ROOTS: [&str; 12] = [
    "kernel/src",
    "userland/linux/demo/src",
    "userland/linux/std/src",
    "userland/derpos/libderp/src",
    "userland/derpos/template/src",
    "userland/windows/controls/src",
    "userland/windows/win/src",
    "userland/windows/winstd/src",
    "userland/windows/shlwapi/src",
    "userland/windows/winbase/src",
    "userland/windows/windll/src",
    "tools/derptool/src",
];

/// Files per rustfmt call (keeps the command line short enough for Windows).
const BATCH: usize = 40;

/// The checkout the command is run in (git worktrees have their own), else the one this binary was built from.
pub(crate) fn repo_root() -> PathBuf {
    let top = Command::new("git").args(["rev-parse", "--show-toplevel"]).output();
    if let Some(dir) = top.ok().filter(|o| o.status.success()) {
        let dir = String::from_utf8_lossy(&dir.stdout).trim().to_string();
        if Path::new(&dir).join("rustfmt.toml").exists() {
            return PathBuf::from(dir);
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").canonicalize().unwrap_or_default();
    // canonicalize gives the extended prefix `\\?\` on Windows; sh and git do not all understand it
    PathBuf::from(root.to_string_lossy().trim_start_matches(r"\\?\"))
}

fn collect(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_dir() {
        let Ok(entries) = std::fs::read_dir(path) else { return };
        let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
        entries.sort();
        for entry in entries {
            if entry.file_name().is_some_and(|n| n != "target") {
                collect(&entry, out);
            }
        }
    } else if path.extension().is_some_and(|e| e == "rs") {
        out.push(path.to_path_buf());
    }
}

/// Names of the `.rs` files that `git diff <args>` lists, as absolute paths.
fn git_rs_files(root: &Path, args: &[&str]) -> Vec<PathBuf> {
    let output = Command::new("git").current_dir(root).arg("diff").args(args).arg("--name-only").output();
    let Ok(output) = output else { return Vec::new() };
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.lines().filter(|l| l.ends_with(".rs")).map(|l| root.join(l)).filter(|p| p.exists()).collect()
}

fn staged_files(root: &Path) -> Vec<PathBuf> {
    git_rs_files(root, &["--cached", "--diff-filter=ACM"])
}

/// Stages the formatted files again; refuses files with unstaged changes (their formatting is left in the tree).
fn restage(root: &Path, files: &[PathBuf], unstaged: &[PathBuf]) -> i32 {
    if let Some(file) = files.iter().find(|f| unstaged.contains(f)) {
        eprintln!("fmt: {} has unstaged changes; stage or stash them and commit again", file.display());
        return 1;
    }
    for batch in files.chunks(BATCH) {
        if !Command::new("git").current_dir(root).arg("add").args(batch).status().is_ok_and(|s| s.success()) {
            eprintln!("fmt: git add failed");
            return 1;
        }
    }
    0
}

/// PATH with the bin directory of the rust toolchain in front: rustfmt.exe loads rustc_driver.dll from there, which
/// fails when rustfmt was installed in a place of its own.
fn path_with_sysroot() -> Option<std::ffi::OsString> {
    let output = Command::new("rustc").args(["--print", "sysroot"]).output().ok()?;
    let sysroot = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let mut paths = vec![PathBuf::from(sysroot).join("bin")];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH")?));
    std::env::join_paths(paths).ok()
}

fn install_hook(root: &Path) -> i32 {
    let hook = root.join(".git").join("hooks").join("pre-commit");
    let exe = root.join("tools/derptool/target/release/derptool");
    // a rustfmt that is not on the PATH (RUSTFMT at install time) is remembered in the hook
    let rustfmt =
        std::env::var("RUSTFMT").map_or(String::new(), |r| format!("export RUSTFMT=\"{}\"\n", r.replace('\\', "/")));
    let script = format!(
        "#!/bin/sh\n# written by `derptool fmt --install-hook`: checks the layout and formats the staged Rust files on every commit\n{1}\
         [ -x \"{0}.exe\" ] || [ -x \"{0}\" ] || exit 0\n\"{0}\" layout || exit 1\nexec \"{0}\" fmt --staged\n",
        exe.display().to_string().replace('\\', "/"),
        rustfmt
    );
    match std::fs::write(&hook, script) {
        Ok(()) => {
            println!("fmt: wrote {}", hook.display());
            0
        }
        Err(e) => {
            eprintln!("fmt: cannot write {}: {e}", hook.display());
            1
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    let root = repo_root();
    let (mut check, mut staged, mut hook, mut paths) = (false, false, false, Vec::new());
    for arg in args {
        match arg.as_str() {
            "--check" => check = true,
            "--staged" => staged = true,
            "--install-hook" => hook = true,
            other => paths.push(PathBuf::from(other)),
        }
    }
    if hook {
        return install_hook(&root);
    }
    let mut files = Vec::new();
    if staged {
        files = staged_files(&root);
    } else if paths.is_empty() {
        ROOTS.iter().for_each(|r| collect(&root.join(r), &mut files));
    } else {
        paths.iter().for_each(|p| collect(p, &mut files));
    }
    if files.is_empty() {
        return 0;
    }
    // look before formatting: afterwards the formatting itself would count as an unstaged change
    let unstaged = if staged && !check { git_rs_files(&root, &[]) } else { Vec::new() };
    let rustfmt = std::env::var("RUSTFMT").unwrap_or_else(|_| "rustfmt".to_string());
    let mut failed = false;
    for batch in files.chunks(BATCH) {
        let mut command = Command::new(&rustfmt);
        if let Some(path) = path_with_sysroot() {
            command.env("PATH", path);
        }
        command.arg("--config-path").arg(root.join("rustfmt.toml"));
        if check {
            command.arg("--check");
        }
        match command.args(batch).status() {
            Ok(status) => failed |= !status.success(),
            Err(e) => {
                eprintln!("fmt: cannot run {rustfmt}: {e} (install it with: rustup component add rustfmt)");
                return 2;
            }
        }
    }
    if failed && check {
        eprintln!("fmt: some files are not formatted; run `derptool fmt` to fix them");
    }
    if staged && !check && !failed {
        return restage(&root, &files, &unstaged);
    }
    i32::from(failed)
}
