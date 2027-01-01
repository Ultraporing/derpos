//! Port of tools/regress.py: the full regression test. Boots builds in QEMU and checks shell output.
//!
//!     derptool regress [--jobs N] [--only g1,g2] [--list] [--skip-heavy] [build dir] [work dir] [linuxwin.img]
//!
//! The checks are split into groups; every group runs its boots one after the other in a work directory of its own
//! (own vars.fd, esp, disk copies, ports), up to N groups at the same time (default 4). The results are printed in
//! the fixed order of the group list, whatever finished first.
//!
//! "-" stands for the default of a position. The build dir defaults to build-rs of this checkout (built with
//! kernel\build.bat when it is missing), the work dir to .regress/<branch> (cleared at the start, so every branch or
//! otherwise only the failed groups stay). Tests with the same QEMU configuration share one boot (`Plan` in util.rs: the steps of
//! the tests one after the other in one VM, every part starting with its own `mount`); a different device, CPU
//! setup, CPU count or the desktop gets a boot of its own. The end of the run says how many QEMUs were started.
//! The optional image is a disk made by real Linux tools (NTFS p1, ext4 p2).
//! project (TEMP/TMP of all children are .scratch/tmp). std only.
//! QEMU_DIR can be overridden. Everything runs headless; nothing is written outside the project (TEMP/TMP of all
//! children are .scratch/tmp). std only.

#[macro_use]
mod util;
mod apfs;
mod automount;
mod autostart;
mod bigimage;
mod bitlocker;
mod bitlocker_bek;
mod brokendll;
mod clock;
mod clock_checks;
mod clock_scripts;
mod console;
mod consoles;
mod context;
mod cpus;
mod debug;
mod disk_recovery;
mod diskbench;
mod display;
mod dos;
mod duress;
mod exfat;
mod ext4_journal;
mod firmware;
mod fs_fat;
mod fs_image;
mod fs_ntfs;
mod fs_robustness;
mod groups;
mod guest;
mod guest_distro;
mod guest_firmware;
mod guest_smp;
mod gui;
mod gui_context;
mod gui_scroll;
mod gui_settings;
mod gui_taskmgr;
mod gui_terms;
mod gui_theme;
mod gui_unlock;
mod gui_wayland;
mod highlight;
mod hostile;
mod limits;
mod linuxrun;
mod login;
mod luks;
mod luks2;
mod luks_write;
mod media;
mod migrate;
mod mux;
mod native;
mod net;
mod ntfs_grown;
mod ntfs_rename;
mod ntp;
mod osdetect;
mod parse;
mod prepare;
mod process;
mod qemu;
mod scenario;
mod scrub;
mod sha;
mod sound;
mod system;
mod tab_complete;
mod textedit;
mod tlsforged;
mod uas;
mod usb;
mod volumes;
mod web;

use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::ops::Index;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use automount::*;
use autostart::*;
use bitlocker::*;
use clock::*;
use clock_checks::*;
use console::*;
use consoles::*;
use context::*;
use cpus::*;
use debug::*;
use diskbench::*;
use display::*;
use dos::*;
use duress::*;
use exfat::*;
use ext4_journal::*;
use fs_fat::*;
use fs_image::*;
use fs_ntfs::*;
use groups::*;
use gui::*;
use gui_context::*;
use gui_scroll::*;
use gui_settings::*;
use gui_taskmgr::*;
use gui_terms::*;
use gui_theme::*;
use gui_unlock::*;
use gui_wayland::*;
use highlight::*;
use limits::*;
use login::*;
use luks::*;
use luks_write::*;
use luks2::*;
use media::*;
use migrate::g_migrate;
use mux::*;
use native::*;
use net::*;
use ntfs_grown::*;
use ntfs_rename::*;
use ntp::*;
use osdetect::*;
use parse::*;
use prepare::*;
use process::*;
use qemu::*;
use scenario::*;
use scrub::*;
use sha::*;
use sound::*;
use system::*;
use tab_complete::*;
use textedit::*;
use uas::*;
use usb::*;
use util::*;
use volumes::*;
use web::*;

/// What every group needs to know (read only, shared by the worker threads).
pub struct Shared {
    pub build: PathBuf,
    pub base_work: PathBuf,
    pub image: Option<PathBuf>,
    pub qemu_dir: PathBuf,
    pub tmp: PathBuf,
    pub web_port: u16,
    pub udisk: PathBuf,
}

/// The outcome of one group.
pub struct Done {
    pub lines: Vec<String>,
    pub names: Vec<String>,
    pub failures: Vec<String>,
    pub secs: f64,
    pub aborted: bool,
}

struct Options {
    jobs: usize,
    only: Vec<String>,
    list: bool,
    skip_heavy: bool,
    /// build dir, work dir, image
    pos: Vec<String>,
}

fn norm_name(n: &str) -> &str {
    n.rfind(" (").map(|i| &n[..i]).unwrap_or(n)
}

fn usage() -> i32 {
    eprintln!(
        "usage: derptool regress [--jobs N] [--only group[,group...]] [--list] [--skip-heavy] [build dir] [work dir] [linuxwin.img]"
    );
    2
}

/// A group is selected by its name or by the beginning of it up to a dash (`fs` selects fs-fat, fs-ntfs, ...).
fn selected(g: &Group, only: &[String]) -> bool {
    only.iter().any(|o| g.name == o || (g.name.starts_with(o.as_str()) && g.name[o.len()..].starts_with('-')))
}

/// The value of `--name value` or `--name=value` at args[*i] (moves `i` past a separate value).
fn flag_value(args: &[String], i: &mut usize, name: &str) -> Option<String> {
    if let Some(v) = args[*i].strip_prefix(&format!("{name}=")) {
        return Some(v.to_string());
    }
    *i += 1;
    args.get(*i).cloned()
}

fn parse_args(args: &[String]) -> Option<Options> {
    let mut o = Options { jobs: 4, only: Vec::new(), list: false, skip_heavy: false, pos: Vec::new() };
    let mut i = 0;
    while i < args.len() {
        let a = args[i].clone();
        match a.split('=').next().unwrap_or("") {
            "--list" => o.list = true,
            "--skip-heavy" => o.skip_heavy = true,
            "--jobs" => o.jobs = flag_value(args, &mut i, "--jobs")?.parse().ok().filter(|&n| n > 0)?,
            "--only" => {
                let v = flag_value(args, &mut i, "--only")?;
                o.only.extend(v.split(',').filter(|s| !s.is_empty()).map(|s| s.to_string()));
            }
            f if f.starts_with("--") => return None,
            _ => o.pos.push(a),
        }
        i += 1;
    }
    Some(o)
}

fn print_list() {
    for g in GROUPS {
        println!("{}{}", g.name, if g.heavy { "  (heavy)" } else { "" });
        for c in g.checks {
            println!("    {c}");
        }
    }
}

/// The default work dir: .regress/<branch>. What earlier runs left in .regress is removed first.
fn default_work(root: &Path) -> PathBuf {
    let out = Command::new("git").arg("-C").arg(root).args(["branch", "--show-current"]).output();
    let name: String = out
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    // earlier runs (of other branches too) are of no use any more
    rmtree(&root.join(".regress"));
    let w = root.join(".regress").join(if name.is_empty() { "detached".to_string() } else { name });
    let _ = fs::create_dir_all(&w);
    w
}

/// Builds the kernel with kernel\build.bat when the build dir has none yet.
fn ensure_kernel(root: &Path, tmp: &Path, build: &Path) {
    let efi = build.join("esp").join("EFI").join("BOOT").join("BOOTX64.EFI");
    if efi.exists() {
        return;
    }
    println!("building the kernel into {}", build.display());
    let script = root.join("kernel").join(if cfg!(windows) { "build.bat" } else { "build.sh" });
    let st = command(&script, tmp).env("OUT", build).current_dir(root.join("kernel")).stdout(Stdio::null()).status();
    if !matches!(st, Ok(s) if s.success()) || !efi.exists() {
        fatal("the kernel build failed");
    }
}

/// The web server the net groups talk to: QEMU's user network reaches the host as 10.0.2.2.
fn start_web(work: &Path) -> u16 {
    let www = work.join("www");
    let _ = fs::create_dir_all(www.join("sub"));
    let _ = fs::write(www.join("index.html"), "DerpOS TCP test OK\r\n");
    // 60750 bytes: the Python test wrote its text files with CRLF on Windows
    let _ = fs::write(www.join("big.txt"), format!("{}\r\n", "x".repeat(79)).repeat(750));
    let _ = fs::write(www.join("sub").join("index.html"), "redirect target OK\r\n");
    serve(www)
}

fn run_group(sh: &Shared, g: &Group, idx: usize) -> Done {
    let t0 = Instant::now();
    let work = sh.base_work.join(format!("g{idx:02}-{}", g.name));
    rmtree(&work);
    let _ = fs::create_dir_all(&work);
    if g.needs & COPY != 0 {
        if let Err(e) = fs::copy(&sh.udisk, work.join("user.img")) {
            fatal(&format!("cannot copy the demo stick: {e}"));
        }
    }
    let mut r = R {
        name: g.name,
        build: sh.build.clone(),
        work,
        image: sh.image.clone(),
        qemu_dir: sh.qemu_dir.clone(),
        tmp: sh.tmp.clone(),
        web_port: sh.web_port,
        udisk: sh.udisk.clone(),
        esp_ready: std::cell::Cell::new(false),
        lines: Vec::new(),
        names: Vec::new(),
        failures: Vec::new(),
    };
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (g.run)(&mut r)));
    let aborted = res.is_err();
    if aborted {
        r.lines.push(format!("FAIL group {} aborted", g.name));
        r.failures.push(format!("group {} aborted", g.name));
    }
    Done { lines: r.lines, names: r.names, failures: r.failures, secs: t0.elapsed().as_secs_f64(), aborted }
}

/// The next group of the queue; the lock is held for this call only, not while the group runs.
fn next_group(queue: &Mutex<Vec<usize>>) -> Option<usize> {
    queue.lock().unwrap_or_else(|e| e.into_inner()).pop()
}

/// Runs the chosen groups on `workers` threads, longest first; returns the results by group index.
fn run_groups(sh: &Shared, chosen: &[usize], workers: usize) -> Vec<Option<Done>> {
    let mut queue: Vec<usize> = chosen.to_vec();
    queue.sort_by_key(|&k| GROUPS[k].weight);
    let queue = Mutex::new(queue);
    let done: Mutex<Vec<Option<Done>>> = Mutex::new((0..GROUPS.len()).map(|_| None).collect());
    std::thread::scope(|s| {
        for w in 0..workers {
            let (queue, done) = (&queue, &done);
            let _ = std::thread::Builder::new().name(format!("group-w{w}")).spawn_scoped(s, move || {
                while let Some(k) = next_group(queue) {
                    let d = run_group(sh, &GROUPS[k], k);
                    let failed = if d.failures.is_empty() { "" } else { ", FAILED" };
                    eprintln!("[{}] {} checks, {:.1} s{failed}", GROUPS[k].name, d.names.len(), d.secs);
                    done.lock().unwrap_or_else(|e| e.into_inner())[k] = Some(d);
                }
            });
        }
    });
    done.into_inner().unwrap_or_else(|e| e.into_inner())
}

/// Runs each failed group once more, with nothing beside it: the desktop checks wait fixed times and can miss them while
/// other VMs share the machine. One that passes now counts, and is named as flaky; one that fails again is a failure.
fn retry_alone(sh: &Shared, done: &mut [Option<Done>]) -> Vec<String> {
    let mut flaky = Vec::new();
    for (k, slot) in done.iter_mut().enumerate() {
        let Some(first) = slot.as_ref().filter(|d| !d.failures.is_empty()) else { continue };
        eprintln!("[{}] failed, running it again alone", GROUPS[k].name);
        for l in &first.lines {
            eprintln!("  first run: {l}");
        }
        let again = run_group(sh, &GROUPS[k], k);
        if again.failures.is_empty() {
            flaky.extend(first.failures.iter().cloned());
        }
        *slot = Some(again);
    }
    flaky
}

/// Prints the results in the fixed order of the group list; returns the failed checks.
fn report(done: &[Option<Done>]) -> Vec<String> {
    let mut failures: Vec<String> = Vec::new();
    for (k, d) in done.iter().enumerate() {
        let Some(d) = d else { continue };
        for l in &d.lines {
            println!("{l}");
        }
        failures.extend(d.failures.iter().cloned());
        if d.aborted {
            continue;
        }
        for n in &d.names {
            let known =
                GROUPS[k].checks.iter().any(|c| *c == n || norm_name(c) == norm_name(n) || c.starts_with(n.as_str()));
            if !known {
                eprintln!("regress: check \"{n}\" of group {} is missing in its list (--list)", GROUPS[k].name);
            }
        }
    }
    failures
}

/// The groups to run: --only, without the heavy ones for --skip-heavy, without those that need a missing image.
fn choose_groups(o: &Options, has_image: bool) -> Vec<usize> {
    let mut chosen = Vec::new();
    for (k, g) in GROUPS.iter().enumerate() {
        if (!o.only.is_empty() && !selected(g, &o.only)) || (o.skip_heavy && g.heavy) {
            continue;
        }
        if g.needs & IMAGE != 0 && !has_image {
            println!("SKIP group {} (no image given)", g.name);
            continue;
        }
        chosen.push(k);
    }
    chosen
}

pub fn run(args: &[String]) -> i32 {
    let Some(o) = parse_args(args) else { return usage() };
    if o.list {
        print_list();
        return 0;
    }
    if let Some(bad) = o.only.iter().find(|n| !GROUPS.iter().any(|g| selected(g, std::slice::from_ref(n)))) {
        eprintln!("regress: unknown group {bad} (see --list)");
        return 2;
    }
    let root = project_root();
    let tmp = root.join(".scratch").join("tmp");
    let _ = fs::create_dir_all(&tmp);
    let arg = |i: usize| o.pos.get(i).filter(|a| a.as_str() != "-").cloned();
    let build = arg(0).map(|b| clean(Path::new(&b))).unwrap_or_else(|| root.join("build-rs"));
    let default_dir = arg(1).is_none();
    let work = arg(1).map(|w| clean(Path::new(&w))).unwrap_or_else(|| default_work(&root));
    let _ = fs::create_dir_all(&work);
    let image = arg(2).map(|i| clean(Path::new(&i)));
    let qemu_dir = PathBuf::from(std::env::var("QEMU_DIR").unwrap_or_else(|_| r"F:\qemu".to_string()));
    let t_all = Instant::now();

    let chosen = choose_groups(&o, image.is_some());
    let needs = chosen.iter().fold(0u8, |a, &k| a | GROUPS[k].needs);
    ensure_kernel(&root, &tmp, &build);
    let udisk = work.join("user.img");
    if needs & (PROGS | COPY) != 0 {
        prepare_programs(&root, &tmp, &work, &udisk);
    }
    let web_port = if needs & WEB != 0 { start_web(&work) } else { 0 };
    let sh = Shared { build, base_work: work, image, qemu_dir, tmp, web_port, udisk };

    let workers = o.jobs.min(chosen.len()).max(1);
    let mut done = run_groups(&sh, &chosen, workers);
    let flaky = if workers > 1 { retry_alone(&sh, &mut done) } else { Vec::new() };
    let failures = report(&done);
    if !flaky.is_empty() {
        println!("FLAKY (failed beside other groups, passed alone): {}", flaky.join(", "));
    }
    let boots = BOOTS.load(std::sync::atomic::Ordering::Relaxed);
    eprintln!("regress: {:.0} s with {workers} concurrent groups, {boots} QEMU boots", t_all.elapsed().as_secs_f64());
    println!("{} {}", if failures.is_empty() { "all passed" } else { "FAILURES:" }, failures.join(", "));
    // the disk images of a run are several GB: only the groups that failed stay, to look at
    if default_dir {
        if failures.is_empty() {
            rmtree(&sh.base_work);
        } else {
            for (k, d) in done.iter().enumerate() {
                if d.as_ref().is_some_and(|d| d.failures.is_empty()) {
                    rmtree(&sh.base_work.join(format!("g{k:02}-{}", GROUPS[k].name)));
                }
            }
        }
    }
    if failures.is_empty() { 0 } else { 1 }
}
