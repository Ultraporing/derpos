//! `derptool dash`: builds DerpOS's /bin/sh (userland/dash/build.sh) in the Linux VM into `.scratch/dash/out/sh`,
//! where the kernel build takes it from. The first run downloads the source and the compiler.

use crate::vmbuild;

pub fn run(args: &[String]) -> i32 {
    if !args.is_empty() {
        eprintln!("usage: derptool dash");
        return 2;
    }
    let build = vmbuild::Build {
        sources: &["userland", "dash"],
        script: "build.sh",
        arguments: "",
        scratch: "dash",
        folder: "out",
        work_gib: 1,
        transfer_mib: 16,
        packages: "e2fsprogs,gcc,musl-dev,make",
        memory_mib: 1024,
    };
    match vmbuild::run(&build) {
        Ok(out) => {
            println!("/bin/sh is in {}", out.display());
            0
        }
        Err(e) => {
            eprintln!("dash: {e}");
            1
        }
    }
}
