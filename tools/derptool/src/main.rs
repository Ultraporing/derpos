//! derptool: all DerpOS host tooling in one Rust program (std only, no external crates).
//! Replaces the Python tools in tools/ one by one. Each tool is a module with `pub fn run(args: &[String]) -> i32`.
//!
//!     cargo run --release --manifest-path tools/derptool/Cargo.toml -- <tool> [args...]

// kernel files tested on the host use it
extern crate alloc;

mod badelf;
mod bochs;
mod c32;
mod check;
mod children;
mod controls;
mod cvescan;
mod dash;
mod debug;
mod deflate;
mod disk;
mod doom;
mod driver;
mod drivers;
mod dstest;
mod elf32;
mod fixtures;
mod fmt;
mod fuzz;
mod fwmanifest;
mod guestroot;
#[cfg(test)]
mod kerneltests;
mod layout;
mod linuxvm;
mod lxbuild;
mod mapgen;
mod mbrwrap;
mod mesa;
mod ne16;
mod ntpd;
mod pe32;
mod pescan;
mod regress;
mod serve;
mod shotcheck;
mod sparse;
mod vmbuild;
mod wayland;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("drive") => driver::run(&args[1..]),
        Some("bochs") => bochs::run(&args[1..]),
        Some("mkdisk") | Some("bootstick") | Some("sysdisk") | Some("mkext4") | Some("mkderpfs") | Some("mk4k")
        | Some("make-roots") | Some("mkunifont") => disk::run(&args[0], &args[1..]),
        Some("ntfs-check") | Some("sign-efi") | Some("sbtest") | Some("varstore") => check::run(&args[0], &args[1..]),
        Some("doom") => {
            let out = args.get(1).map_or("userland/doom/target/DOOM.EXE", String::as_str);
            doom::build(std::path::Path::new("."), std::path::Path::new(out)).map_or_else(
                |e| {
                    eprintln!("{e}");
                    1
                },
                |()| 0,
            )
        }
        Some("fmt") => fmt::run(&args[1..]),
        Some("firmware-manifest") => fwmanifest::run(&args[1..]),
        Some("layout") => layout::run(&args[1..]),
        Some("mapgen") => mapgen::run(&args[1..]),
        Some("debug") => debug::run(&args[1..]),
        Some("fuzz") => fuzz::run(&args[1..]),
        Some("guestroot") => guestroot::run(&args[1..]),
        Some("linuxvm") => linuxvm::run(&args[1..]),
        Some("lxbuild") => lxbuild::run(&args[1..]),
        Some("mesa") => mesa::run(&args[1..]),
        Some("wayland") => wayland::run(&args[1..]),
        Some("dash") => dash::run(&args[1..]),
        Some("regress") => regress::run(&args[1..]),
        Some("mbrwrap") => mbrwrap::run(&args[1..]),
        Some("fixture") | Some("verify") => fixtures::run(&args[0], &args[1..]),
        Some("serve") => serve::run(&args[1..]),
        Some("ntpd") => ntpd::run(&args[1..]),
        Some("cvescan") => cvescan::run(&args[1..]),
        Some("sparse") | Some("unsparse") => sparse::run(&args[0], &args[1..]),
        Some("drivers") => drivers::run(&args[1..]),
        Some("pescan") => pescan::run(&args[1..]),
        _ => {
            eprintln!(
                "usage: derptool <drive|bochs|mkdisk|bootstick|sysdisk|mkext4|mkderpfs|mk4k|make-roots|mkunifont|ntfs-check|sign-efi|sbtest|varstore|fmt|firmware-manifest|layout|fuzz|linuxvm|lxbuild|mesa|wayland|dash|regress|mbrwrap|mapgen|fixture|verify|serve|ntpd|cvescan|sparse|unsparse|drivers|pescan|debug> [args]"
            );
            2
        }
    };
    std::process::exit(code);
}
