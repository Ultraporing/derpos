//! `derptool mesa`: builds Mesa for DerpOS (userland/mesa/build.sh) in the Linux VM into `.scratch/mesa/out`:
//! `mesa.img`, a disk with the libraries, drivers and test programs, and `manifest.txt`. The first run downloads the
//! source and the build packages into `.scratch/mesa/work.img` (16 GiB, delete it to free the space). Without a
//! hypervisor (env QEMU_ACCEL=whpx or kvm) the build takes hours.

use crate::vmbuild;

pub fn run(args: &[String]) -> i32 {
    if !args.is_empty() {
        eprintln!("usage: derptool mesa");
        return 2;
    }
    let build = vmbuild::Build {
        sources: &["userland", "mesa"],
        script: "build.sh",
        arguments: "",
        scratch: "mesa",
        folder: "out",
        work_gib: 16,
        transfer_mib: 768,
        packages: "e2fsprogs",
        memory_mib: 8192,
    };
    match vmbuild::run(&build) {
        Ok(out) => {
            println!("Mesa is in {}", out.display());
            0
        }
        Err(e) => {
            eprintln!("mesa: {e}");
            1
        }
    }
}
