//! `derptool lxbuild`: builds the Linux driver modules (kernel/lx/build.sh) in the Linux VM and puts them into
//! `.scratch/lxbuild/out`, where the kernel build looks for them. The first run downloads the Linux source into
//! `.scratch/lxbuild/work.img` (8 GiB; delete it to free the space). env QEMU_ACCEL=whpx makes it much faster.

use crate::vmbuild;
use std::fs;
use std::path::Path;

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
    let build = vmbuild::Build {
        sources: &["kernel", "lx"],
        script,
        arguments: extra,
        scratch: "lxbuild",
        folder,
        work_gib: 8,
        transfer_mib: 128,
        packages: PACKAGES,
        memory_mib: 4096,
    };
    let out = vmbuild::run(&build)?;
    println!("modules are in {}", out.display());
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

const NVIDIA_LICENCE: &str = "https://www.nvidia.com/en-us/drivers/nvidia-license/linux/";

/// `lxbuild nvidia-firmware`: NVIDIA's firmware out of NVIDIA's own driver package (550 MB), only when the user says
/// that its licence is accepted; DerpOS shows that licence again before it uses the files.
fn nvidia_firmware(accepted: bool) -> Result<(), String> {
    if !accepted {
        return Err(format!(
            "this downloads NVIDIA's driver package from NVIDIA under NVIDIA's licence ({NVIDIA_LICENCE}).\n\
             Read it, then run `derptool lxbuild nvidia-firmware --accept-licence`."
        ));
    }
    let build = vmbuild::Build {
        sources: &["kernel", "lx"],
        script: "nvfirmware.sh",
        arguments: "",
        scratch: "nvfirmware",
        folder: "out",
        work_gib: 4,
        transfer_mib: 256,
        packages: "e2fsprogs,zstd,xz,tar,coreutils",
        memory_mib: 4096,
    };
    let out = vmbuild::run(&build)?;
    println!("put this folder on a volume DerpOS can read and run `firmware get nvidia <folder>`: {}", out.display());
    Ok(())
}

/// `derptool lxbuild`; with `ids` (vendor:device, hex) the drivers for these PCI devices into `.scratch/lxbuild/extra`.
pub fn run(ids: &[String]) -> i32 {
    let result = if ids.first().is_some_and(|i| i == "nvidia-firmware") {
        nvidia_firmware(ids[1..] == ["--accept-licence"])
    } else if ids == ["all"] {
        build("buildall.sh", "", "all")
    } else if ids == ["nvidia"] {
        // NVIDIA's open kernel modules (#328) and the DRM modules they sit on
        build("nvidia.sh", "", "extra")
    } else if ids.is_empty() {
        build("build.sh", "", "out")
    } else if ids.iter().all(|i| valid_id(i)) {
        build("buildid.sh", &ids.join(" "), "extra")
    } else {
        Err(String::from("an id is vendor:device in hex, e.g. 8086:10d3, or gpu, or nvidia or nvidia-firmware alone"))
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("lxbuild: {e}");
            1
        }
    }
}
