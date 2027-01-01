//! `derptool wayland`: builds the unmodified Wayland programs of the desktop's regression test
//! (userland/wayland/build.sh) in the Linux VM into `.scratch/wayland/out/wayland.img`. The first run downloads the
//! pinned sources and the build packages into `.scratch/wayland/work.img` (8 GiB, delete it to free the space).
//! Without a hypervisor (env QEMU_ACCEL=whpx or kvm) the build takes long.

use crate::vmbuild;

pub fn run(args: &[String]) -> i32 {
    if !args.is_empty() {
        eprintln!("usage: derptool wayland");
        return 2;
    }
    let build = vmbuild::Build {
        sources: &["userland", "wayland"],
        script: "build.sh",
        arguments: "",
        scratch: "wayland",
        folder: "out",
        work_gib: 8,
        transfer_mib: 192,
        packages: "e2fsprogs",
        memory_mib: 4096,
    };
    match vmbuild::run(&build) {
        Ok(out) => {
            println!("the Wayland programs are in {}", out.display());
            0
        }
        Err(e) => {
            eprintln!("wayland: {e}");
            1
        }
    }
}
