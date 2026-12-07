//! `derptool fmt [--check] [--staged] [--install-hook] [paths...]`: formats the Rust code of the repository with
//! rustfmt and the `rustfmt.toml` in the repository root.
//!
//! Without paths it covers the kernel, the user programs and the tools. `--check` changes nothing and fails when a
//! file is not formatted. `--staged` looks only at the files staged in git (what the pre-commit hook does).
//! `--install-hook` writes `.git/hooks/pre-commit`, which runs `derptool fmt --check --staged`.
//! rustfmt is taken from the environment variable RUSTFMT, or from the PATH (rustup component add rustfmt).

use std::path::{Path, PathBuf};
use std::process::Command;

/// Code directories, relative to the repository root.
const ROOTS: [&str; 7] = [
    "kernel/src",
    "user/src",
    "user-std/src",
    "user-win/src",
    "user-winstd/src",
    "user-windll/src",
    "tools/derptool/src",
];

/// Files per rustfmt call (keeps the command line short enough for Windows).
const BATCH: usize = 40;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").canonicalize().unwrap_or_default()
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

fn staged_files(root: &Path) -> Vec<PathBuf> {
    let output =
        Command::new("git").current_dir(root).args(["diff", "--cached", "--name-only", "--diff-filter=ACM"]).output();
    let Ok(output) = output else { return Vec::new() };
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.lines().filter(|l| l.ends_with(".rs")).map(|l| root.join(l)).filter(|p| p.exists()).collect()
}

fn install_hook(root: &Path) -> i32 {
    let hook = root.join(".git").join("hooks").join("pre-commit");
    let exe = root.join("tools/derptool/target/release/derptool");
    let script = format!(
        "#!/bin/sh\n# written by `derptool fmt --install-hook`\nexec \"{}\" fmt --check --staged\n",
        exe.display().to_string().replace('\\', "/")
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
    let rustfmt = std::env::var("RUSTFMT").unwrap_or_else(|_| "rustfmt".to_string());
    let mut failed = false;
    for batch in files.chunks(BATCH) {
        let mut command = Command::new(&rustfmt);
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
    i32::from(failed)
}
