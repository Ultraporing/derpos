//! `derptool sysdisk`: a disk image in the layout of #62 (docs/install.md). Partition 1 is a FAT32 EFI system
//! partition with only the loader `EFI/BOOT/BOOTX64.EFI`; partition 2 is the system volume: DerpFS, GPT type
//! DerpFS, GPT name and label `DSystem`, holding `derpos.conf`, `derpos.users`, `drivers/`, start scripts and user
//! data. No QEMU needed.
//!
//!     derptool sysdisk <img> <BOOTX64.EFI> [size=<MiB of DSystem>] [drivers=<folder>] [HOSTFILE=/path ...]
//!
//! A new image gets both partitions; the files go to DSystem (`drivers=` puts every file of the folder into
//! `/drivers/`). An existing image only gets the new kernel on its ESP: DSystem with settings and accounts stays.

use super::bootstick::{self, Plan};
use super::common::*;

pub const SYSTEM_NAME: &str = "DSystem";

pub fn run(args: &[String]) -> R<i32> {
    const USAGE: &str = "usage: sysdisk <img> <BOOTX64.EFI> [size=<MiB>] [drivers=<folder>] [HOSTFILE=/path ...]";
    let [path, efi, rest @ ..] = args else { return Err(USAGE.into()) };
    let mut plan = Plan::default();
    for word in rest {
        if !plan.option(word)? {
            if !word.contains("=/") {
                return Err(format!("{word}: expected HOSTFILE=/path, size=<MiB> or drivers=<folder>"));
            }
            plan.files.push(word.clone());
        }
    }
    if bootstick::install(path, efi, &plan)? {
        println!("created {path}: ESP (loader only) + DerpFS system volume {SYSTEM_NAME}");
    } else {
        println!("{path}: kernel replaced, {SYSTEM_NAME} kept");
    }
    Ok(0)
}
