//! A build inside the Linux VM (`derptool lxbuild`, `derptool mesa`): a folder of the repository goes in as a tar
//! archive on a transfer disk, a script of it runs with a work disk that is kept between builds, and the files the
//! script writes come back into a folder below `.scratch`.

use crate::linuxvm;
use std::fs::{self, File};
use std::path::Path;
use std::process::Command;

pub struct Build<'a> {
    /// Folder of the repository that goes into the VM.
    pub sources: &'a [&'a str],
    /// Script of that folder; it gets the work folder, the output folder and `arguments`.
    pub script: &'a str,
    pub arguments: &'a str,
    /// Folder below `.scratch` with the work disk, and the folder below it for the results.
    pub scratch: &'a str,
    pub folder: &'a str,
    pub work_gib: u64,
    /// Size of the transfer disk: the sources must fit in it, and the results.
    pub transfer_mib: u64,
    pub packages: &'a str,
    pub memory_mib: u32,
}

/// Runs the build and returns the folder with the results.
pub fn run(b: &Build) -> Result<std::path::PathBuf, String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let dir = root.join(".scratch").join(b.scratch);
    let out = dir.join(b.folder);
    // nothing of an earlier build: after a failure a later step must not take it
    // (the files only: a shell may stand in the folder)
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(&out).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let removed = if path.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
        removed.map_err(|e| e.to_string())?;
    }
    let (work, xfer) = (dir.join("work.img"), dir.join("xfer.img"));
    let new = !work.exists();
    if new {
        File::create(&work).and_then(|f| f.set_len(b.work_gib << 30)).map_err(|e| e.to_string())?;
    }
    let tar = |args: &[&std::ffi::OsStr]| {
        let status = Command::new("tar").args(args).status().map_err(|e| format!("cannot run tar: {e}"))?;
        status.success().then_some(()).ok_or_else(|| String::from("tar failed"))
    };
    let source = b.sources.iter().fold(root, |p, part| p.join(part));
    tar(&["-cf".as_ref(), xfer.as_ref(), "-C".as_ref(), source.as_ref(), ".".as_ref()])?;
    let resize = fs::OpenOptions::new().write(true).open(&xfer).and_then(|f| f.set_len(b.transfer_mib << 20));
    resize.map_err(|e| e.to_string())?;
    // the transfer disk gets the results only if the build succeeded
    let (script, arguments) = (b.script, b.arguments);
    let format = if new { "mkfs.ext4 -q /dev/sda; " } else { "" };
    let commands = format!(
        "modprobe ext4; mkdir -p /w; {format}mount /dev/sda /w && rm -rf /w/in /w/out && mkdir /w/in && \
         tar -x -C /w/in -f /dev/vda && {{ sh /w/in/{script} /w /w/out {arguments} >/w/log 2>&1; s=$?; \
         grep -E 'error:' /w/log | head -80; tail -40 /w/log; [ $s = 0 ]; }} \
         && tar -c -C /w/out -f /dev/vda .; r=$?; sync; umount /w; (exit $r)"
    );
    let memory = b.memory_mib.to_string();
    let args: Vec<String> = [
        "--disk",
        &work.to_string_lossy(),
        "--xfer",
        &xfer.to_string_lossy(),
        "--pkg",
        b.packages,
        "--smp",
        "8",
        "--mem",
        &memory,
        "--timeout",
        "7200",
        &commands,
    ]
    .iter()
    .map(|s| String::from(*s))
    .collect();
    if linuxvm::run(&args) != 0 {
        return Err("the build in the Linux VM failed".into());
    }
    tar(&["-xf".as_ref(), xfer.as_ref(), "-C".as_ref(), out.as_ref()])?;
    fs::remove_file(&xfer).map_err(|e| e.to_string())?;
    Ok(out)
}
