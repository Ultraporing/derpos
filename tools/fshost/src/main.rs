//! Runs the kernel's btrfs, XFS, HFS+ and APFS drivers on the host against image files (issue #271).
//!
//!     fshost suite                              (the bounded run on tools/fixtures)
//!     fshost walk <fs> <image>
//!     fshost powercut <fs> <image> [--many n | --split-folder | --parents] [--per-change n] [--keep folder every]
//!     fshost compare <fs> <image> <states file>   (the .states files that `powercut --keep` writes)
//!     fshost crafted <fs> <image> [folder to keep the built volume in]
//!     fshost hostile <fs> <image> [--rounds n] [--seed n] [--round n]
//!
//! <fs> is btrfs, xfs, hfsplus or apfs; <image> a volume, also in the sparse form of `derptool sparse`. The image
//! file is never written. Exit code 1 if something was found.

extern crate alloc;

mod checks;
mod crafted;
mod disk;
mod hostile;
mod kernel;
mod ops;
mod pieces;
mod powercut;
mod seal;
mod sparse;
mod suite;
mod walk;
mod watch;

pub use kernel::{block, clock, cpu, files, mem, part};

#[path = "../../../kernel/src"]
mod shared {
    pub mod apfs;
    pub mod btrfs;
    pub mod crc32c;
    pub mod crypto;
    pub mod fs;
    pub mod hfsplus;
    pub mod hw;
    pub mod xfs;
}
pub use shared::{apfs, btrfs, crc32c, crypto, fs, hfsplus, hw, xfs};

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

/// The kernel has no memory to spare: one allocation beyond this from a small volume would end it.
const HUGE: usize = 256 << 20;

struct Watched;

unsafe impl GlobalAlloc for Watched {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // whole images are held outside of the driver only
        if layout.size() > HUGE && watch::ACTIVE.load(std::sync::atomic::Ordering::Relaxed) {
            // neither the formatting of numbers nor standard error allocates
            let (fs, step, number) = watch::place();
            let _ = writeln!(std::io::stderr(), "FAIL {fs}: allocation of {} bytes in {step} {number}", layout.size());
            return std::ptr::null_mut();
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Watched = Watched;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let number = |name: &str, or: u64| {
        args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map_or(or, |v| v.parse().expect(name))
    };
    if args.first().is_some_and(|a| a == "suite") {
        set_panic_hook();
        watch::start_watchdog();
        return match suite::run() {
            Ok(ok) => ExitCode::from(u8::from(!ok)),
            Err(e) => {
                println!("FAIL {e}");
                ExitCode::from(1)
            }
        };
    }
    let [command, fs, image, ..] = args.as_slice() else {
        eprintln!("usage: fshost walk|powercut|compare|crafted|hostile btrfs|xfs|hfsplus|apfs <image> [options]");
        return ExitCode::from(2);
    };
    let image = match std::fs::read(image).map_err(|e| e.to_string()).and_then(sparse::open) {
        Ok(image) => image,
        Err(e) => {
            eprintln!("{image}: {e}");
            return ExitCode::from(2);
        }
    };
    let mount = walk::driver(fs);
    set_panic_hook();
    watch::start_watchdog();
    let failed = match command.as_str() {
        "walk" => match watched(|| walk::read(mount, &disk::Disk::new(&image))) {
            Ok(tree) => {
                print!("{}", walk::text(&tree));
                false
            }
            Err(e) => {
                println!("refused: {e}");
                true
            }
        },
        // is the image in one of the states of the file (separated by an empty line)?
        "compare" => match (watched(|| walk::read(mount, &disk::Disk::new(&image))), std::fs::read_to_string(&args[3]))
        {
            (Ok(tree), Ok(states)) => {
                // what the Linux tools add is not a difference
                let ours: String = walk::text(&tree)
                    .lines()
                    .filter(|l| !l.starts_with("/lost+found"))
                    .map(|l| l.to_owned() + "\n")
                    .collect();
                let same = states.split("\n\n").any(|state| state.trim_end() == ours.trim_end());
                println!("{}", if same { "old or new state" } else { "OTHER STATE" });
                if !same {
                    print!("{ours}");
                }
                !same
            }
            (Err(e), _) => {
                println!("refused: {e}");
                true
            }
            (_, Err(e)) => {
                println!("{e}");
                true
            }
        },
        "powercut" => {
            let keep = args.iter().position(|a| a == "--keep").map(|i| {
                let every = args[i + 2].parse().expect("--keep folder every");
                (PathBuf::from(&args[i + 1]), every)
            });
            let settings = powercut::Settings {
                ops: match () {
                    () if args.iter().any(|a| a == "--split-folder") => ops::split_folder(),
                    () if args.iter().any(|a| a == "--parents") => ops::parents(),
                    () => ops::script(number("--many", 60) as usize),
                },
                per_change: number("--per-change", u64::from(u32::MAX)) as usize,
                keep,
            };
            match powercut::run(fs, mount, &image, &settings) {
                Ok(r) => {
                    println!(
                        "{fs} power cut: {} changes, {} cuts, {} refused to be written, {} images kept, {} failures",
                        r.changes,
                        r.cuts,
                        r.refused,
                        r.kept,
                        r.failures.len()
                    );
                    r.failures.iter().for_each(|f| println!("FAIL {f}"));
                    !r.failures.is_empty()
                }
                Err(e) => {
                    println!("FAIL {fs} power cut: {e}");
                    true
                }
            }
        }
        "crafted" => {
            let failures = crafted::run(fs, mount, &image, args.get(3).map(std::path::Path::new));
            failures.iter().for_each(|f| println!("FAIL {fs}: {f}"));
            !failures.is_empty()
        }
        "hostile" => {
            let (rounds, seed) = (number("--rounds", 2000), number("--seed", 1));
            let only = args.iter().any(|a| a == "--round").then(|| number("--round", 0));
            let (found, reached) = hostile::run(fs, mount, &image, seed, rounds, only);
            println!(
                "{fs} hostile: {rounds} rounds, seed {seed} ({} read, {} written to, {} changes), {} kinds of crash",
                reached.read,
                reached.written,
                reached.changes,
                found.len()
            );
            found.iter().for_each(|f| println!("FAIL {f}"));
            !found.is_empty()
        }
        _ => {
            eprintln!("unknown command {command}");
            return ExitCode::from(2);
        }
    };
    ExitCode::from(u8::from(failed))
}

fn watched<T>(call: impl FnOnce() -> T) -> T {
    let _watch = watch::Watch::new(watch::Step::Call, 0);
    call()
}

/// Panics of the driver are collected by the test that runs it, all others are printed.
fn set_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let place = info.location().map_or_else(String::new, |l| format!("{}:{}", l.file(), l.line()));
        let text = info.payload().downcast_ref::<&str>().map(|s| s.to_string());
        let text = text.or_else(|| info.payload().downcast_ref::<String>().cloned()).unwrap_or_default();
        if !hostile::INSIDE.load(std::sync::atomic::Ordering::Relaxed) {
            eprintln!("panic: {place}: {text}");
        }
        *hostile::PANIC.lock().unwrap() = format!("{place}: {text}");
    }));
}
