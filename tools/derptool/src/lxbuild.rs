//! `derptool lxbuild`: builds the Linux driver modules (kernel/lx/build.sh) in the Linux VM and puts them into
//! `.scratch/lxbuild/out`, where the kernel build looks for them. The first run downloads the Linux source into
//! `.scratch/lxbuild/work.img` (8 GiB; delete it to free the space). env QEMU_ACCEL=whpx makes it much faster.

use crate::linuxvm;
use std::fs::{self, File};
use std::path::Path;
use std::process::Command;

const PACKAGES: &str = "e2fsprogs,clang,lld,llvm,make,flex,bison,bc,perl,xz,elfutils-dev,openssl-dev,gcc,\
                        musl-dev,bash,linux-headers,findutils,diffutils,tar";

fn valid_id(id: &str) -> bool {
    // `gpu`: the DRM drivers and what they lack; `dir:<folder of the Linux source>`: every driver of a folder
    if id == "gpu" {
        return true;
    }
    if let Some(folder) = id.strip_prefix("dir:") {
        return !folder.is_empty() && folder.bytes().all(|b| b.is_ascii_alphanumeric() || b"/_-".contains(&b));
    }
    id.split_once(':').is_some_and(|(v, d)| {
        [v, d].iter().all(|p| (1..=4).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_hexdigit()))
    })
}

/// Runs `script` of kernel/lx in the VM with `extra` arguments; the files it writes land in `.scratch/lxbuild/<folder>`.
fn build(script: &str, extra: &str, folder: &str) -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let dir = root.join(".scratch").join("lxbuild");
    let out = dir.join(folder);
    // no modules of an earlier build: after a failure the kernel build must not take them
    // (the files only: a shell may stand in the folder)
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(&out).map_err(|e| e.to_string())? {
        fs::remove_file(entry.map_err(|e| e.to_string())?.path()).map_err(|e| e.to_string())?;
    }
    let (work, xfer) = (dir.join("work.img"), dir.join("xfer.img"));
    let new = !work.exists();
    if new {
        File::create(&work).and_then(|f| f.set_len(8 << 30)).map_err(|e| e.to_string())?;
    }
    let tar = |args: &[&std::ffi::OsStr]| {
        let status = Command::new("tar").args(args).status().map_err(|e| format!("cannot run tar: {e}"))?;
        status.success().then_some(()).ok_or_else(|| String::from("tar failed"))
    };
    let lx = root.join("kernel").join("lx");
    tar(&["-cf".as_ref(), xfer.as_ref(), "-C".as_ref(), lx.as_ref(), ".".as_ref()])?;
    let resize = fs::OpenOptions::new().write(true).open(&xfer).and_then(|f| f.set_len(128 << 20));
    resize.map_err(|e| e.to_string())?;
    // the transfer disk gets the modules only if the build succeeded
    let commands = format!(
        "modprobe ext4; mkdir -p /w; {}mount /dev/sda /w && rm -rf /w/in /w/out && mkdir /w/in && \
         tar -x -C /w/in -f /dev/vda && {{ sh /w/in/{script} /w /w/out {extra} >/w/log 2>&1; s=$?; grep -E 'error:' /w/log | head -80; tail -40 /w/log; [ $s = 0 ]; }} \
         && tar -c -C /w/out -f /dev/vda .; r=$?; sync; umount /w; (exit $r)",
        if new { "mkfs.ext4 -q /dev/sda; " } else { "" }
    );
    let args: Vec<String> = [
        "--disk",
        &work.to_string_lossy(),
        "--xfer",
        &xfer.to_string_lossy(),
        "--pkg",
        PACKAGES,
        "--smp",
        "8",
        "--mem",
        "4096",
        "--timeout",
        "3600",
        &commands,
    ]
    .iter()
    .map(|s| String::from(*s))
    .collect();
    if linuxvm::run(&args) != 0 {
        return Err("the build in the Linux VM failed".into());
    }
    tar(&["-xf".as_ref(), xfer.as_ref(), "-C".as_ref(), out.as_ref()])?;
    println!("modules are in {}", out.display());
    fs::remove_file(&xfer).map_err(|e| e.to_string())?;
    check_emul(&out)
}

/// The emulation layer may only import from DerpOS itself (`dk_*`): with any other symbol open it does not load,
/// and then no Linux driver does. The build itself only warns about this.
fn check_emul(out: &Path) -> Result<(), String> {
    let Ok(list) = fs::read_to_string(out.join("emul.undefined")) else {
        return Ok(()); // this kind of build does not copy emul.ko
    };
    let open: Vec<&str> = list.split_whitespace().filter(|s| !s.starts_with("dk_")).collect();
    if open.is_empty() { Ok(()) } else { Err(format!("emul.ko lacks: {}", open.join(" "))) }
}

/// `derptool lxbuild`; with `ids` (vendor:device, hex) the drivers for these PCI devices into `.scratch/lxbuild/extra`.
pub fn run(ids: &[String]) -> i32 {
    let result = if ids == ["all"] {
        build("buildall.sh", "", "all")
    } else if ids == ["nvidia"] {
        // NVIDIA's open kernel modules (#328) and the DRM modules they sit on
        build("nvidia.sh", "", "extra")
    } else if ids.is_empty() {
        build("build.sh", "", "out")
    } else if ids.iter().all(|i| valid_id(i)) {
        build("buildid.sh", &ids.join(" "), "extra")
    } else {
        Err(String::from("an id is vendor:device in hex, e.g. 8086:10d3, or gpu, or nvidia alone"))
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("lxbuild: {e}");
            1
        }
    }
}
