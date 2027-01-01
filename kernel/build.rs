//! With the feature `linux-drivers`: takes the Linux modules the kernel embeds from `DERP_LX_MODULES` (default:
//! where `derptool lxbuild` puts them). They are built on Linux by lx/build.sh. `DERP_LX_BUILTIN` (comma separated
//! names, default all) limits which drivers are embedded; the others can come from the boot volume (`lx/disk.rs`).
//! `DERP_DRIVER_KEY` names the public key that signed driver sets must have (default `lx/driver-key.bin`; without
//! one, no set from disk is loaded), `DERP_DRIVER_MIN_SERIAL` the lowest serial of a set that is accepted.

use std::path::PathBuf;

/// The GPU drivers (#321), loaded on request only (`src/lx/gpu.rs` has their order).
const GPU_DRIVERS: &[&str] = &[
    "lxgpu",
    "virtio_ring",
    "virtio",
    "virtio_pci_modern_dev",
    "virtio_pci_legacy_dev",
    "virtio_pci",
    "virtio_dma_buf",
    "drm_panel_orientation_quirks",
    "i2c-core",
    "drm",
    "drm_shmem_helper",
    "drm_kms_helper",
    "derpkms",
    "virtio-gpu",
    // amdgpu and what it sits on
    "drm_panel_backlight_quirks",
    "i2c-algo-bit",
    "backlight",
    "hwmon",
    "drm_buddy",
    "drm_exec",
    "drm_suballoc_helper",
    "gpu-sched",
    "ttm",
    "drm_display_helper",
    "drm_ttm_helper",
    "amdxcp",
    "amdgpu",
    "derpttm",
    // i915 and xe and what they sit on beyond the above
    "lxintel",
    "intel-gtt",
    "drm_gpuvm",
    "drm_gpusvm_helper",
    "i915",
    "derpi915",
    "xe",
    "derpxe",
    // what only NVIDIA's open modules need (#328)
    "lxnv",
];

/// NVIDIA's open modules (`derptool lxbuild nvidia`): embedded only from the folder `DERP_LX_NVIDIA` names, for tests
/// and private builds; released images hold nothing of NVIDIA's.
const NVIDIA_DRIVERS: &[&str] = &["nvidia", "nvidia-modeset", "nvidia-drm", "nvidia-uvm"];

const DRIVERS: &[&str] = &[
    "e1000",
    "e1000e",
    "igb",
    "igc",
    "r8169",
    "e100",
    "ne2k-pci",
    "pcnet32",
    "atlantic",
    "atl1",
    "atl2",
    "atl1e",
    "atl1c",
    "alx",
    "tg3",
    "tulip",
    "skge",
    "sky2",
    "jme",
    "forcedeth",
    "sis900",
    "via-rhine",
    "via-velocity",
    "vmxnet3",
    // USB adapters with a protocol of their own (those of the CDC ECM class are DerpOS's)
    "asix",
    "ax88179_178a",
    "aqc111",
    "smsc75xx",
    "smsc95xx",
    "lan78xx",
    "dm9601",
    "sr9700",
    "sr9800",
    "mcs7830",
    "rndis_host",
];

/// A DLL of DerpOS's own (`source` is a crate without dependencies), which the loader serves to Windows programs.
/// `sysroot`: where the target's standard library is, if rustup did not install it.
fn user_dll(source: &str, name: &str, link: &[&str], (target, sysroot): (&str, Option<&str>)) {
    println!("cargo:rerun-if-changed=../{source}");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_default()).join(format!("{name}.dll"));
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let mut command = std::process::Command::new(rustc);
    command.args(["--edition", "2024", "--target", target, "--crate-type", "cdylib"]);
    command.args(sysroot.iter().map(|path| format!("--sysroot={path}")));
    command.args(["--crate-name", name, "-C", "panic=abort", "-C", "opt-level=s", "-C", "debuginfo=0"]);
    command.args(["-C", "linker=rust-lld", "-C", "link-arg=/NODEFAULTLIB"]);
    command.args(link.iter().flat_map(|arg| ["-C", *arg]));
    command.args(["-C", "link-arg=/DYNAMICBASE", "-o"]).arg(out).arg(format!("../{source}/src/lib.rs"));
    let built = command.status().is_ok_and(|s| s.success());
    let elsewhere = match target.starts_with("i686") {
        true => format!(", or DERP_I686_WIN_SYSROOT naming an unpacked rust-std of it; it is {sysroot:?}"),
        false => String::new(),
    };
    assert!(built, "cannot build {name}.dll (needs: rustup target add {target}{elsewhere})");
}

/// The earliest time this kernel can be running: `SOURCE_DATE_EPOCH`, else the time of the checked out commit,
/// else 2024-01-01 (a source archive without git). The same sources give the same value.
fn build_time() {
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
    if std::path::Path::new("../.git/logs/HEAD").exists() {
        println!("cargo:rerun-if-changed=../.git/logs/HEAD");
    }
    let from_git = || {
        let out = std::process::Command::new("git").args(["log", "-1", "--format=%ct"]).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let seconds = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .or_else(from_git)
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(1_704_153_600);
    println!("cargo:rustc-env=DERP_BUILD_UNIX={seconds}");
}

/// The `/bin/sh` of Linux programs: dash, built by `derptool dash` (userland/dash/build.sh) or named by `DERP_SH`.
/// A kernel built without it has no shell of its own, which the build says.
fn shell() {
    println!("cargo:rerun-if-env-changed=DERP_SH");
    let built = "../.scratch/dash/out";
    // watched as a folder that exists: a missing path would run this script again on every build
    let _ = std::fs::create_dir_all(built);
    let from = std::env::var("DERP_SH").ok().filter(|p| !p.is_empty()).unwrap_or_else(|| format!("{built}/sh"));
    println!("cargo:rerun-if-changed={built}");
    if std::path::Path::new(&from).exists() {
        println!("cargo:rerun-if-changed={from}");
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_default()).join("binsh.elf");
    let program = std::fs::read(&from).unwrap_or_default();
    if program.is_empty() {
        println!("cargo:warning=no /bin/sh for Linux programs: run `derptool dash` (or set DERP_SH)");
        assert!(std::env::var_os("DERP_SH_REQUIRED").is_none(), "{from} is missing");
    }
    println!("cargo:rerun-if-env-changed=DERP_SH_REQUIRED");
    std::fs::write(out, program).expect("cannot write /bin/sh");
}

fn main() {
    build_time();
    shell();
    let x64 = ("x86_64-pc-windows-msvc", None);
    let sysroot = std::env::var("DERP_I686_WIN_SYSROOT").ok().filter(|p| !p.is_empty());
    println!("cargo:rerun-if-env-changed=DERP_I686_WIN_SYSROOT");
    user_dll("userland/windows/shlwapi", "shlwapi", &["link-arg=/ENTRY:DllMain"], x64);
    user_dll("userland/windows/winbase", "derpbase", &["link-arg=/NOENTRY"], x64);
    // the same crate for 32 bit programs
    let x86 = ("i686-pc-windows-msvc", sysroot.as_deref());
    user_dll("userland/windows/winbase", "derpbase32", &["link-arg=/NOENTRY"], x86);
    // programs import DirectSound by number; for 32 bit the linker wants the decorated name behind the plain one
    let numbers = [
        ("DirectSoundCreate", 12, 1),
        ("DirectSoundEnumerateA", 8, 2),
        ("DirectSoundEnumerateW", 8, 3),
        ("DirectSoundCreate8", 12, 11),
    ];
    for (dll, (target, sysroot)) in [("dsound", x64), ("dsound32", x86)] {
        let exports: Vec<String> = numbers
            .iter()
            .map(|&(name, bytes, number)| match target.starts_with("i686") {
                true => format!("link-arg=/EXPORT:{name}=_{name}@{bytes},@{number}"),
                false => format!("link-arg=/EXPORT:{name},@{number}"),
            })
            .collect();
        let link: Vec<&str> = ["link-arg=/NOENTRY"].into_iter().chain(exports.iter().map(String::as_str)).collect();
        user_dll("userland/windows/dsound", dll, &link, (target, sysroot));
    }
    for name in [
        "DERP_LX_MODULES",
        "DERP_LX_BUILTIN",
        "DERP_LX_USB",
        "DERP_DRIVER_KEY",
        "DERP_DRIVER_MIN_SERIAL",
        "DERP_LX_NVIDIA",
    ] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    if std::env::var_os("CARGO_FEATURE_LINUX_DRIVERS").is_none() {
        return;
    }
    let from = std::env::var("DERP_LX_MODULES").unwrap_or_else(|_| String::from("../.scratch/lxbuild/out"));
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_default());
    let builtin = std::env::var("DERP_LX_BUILTIN").unwrap_or_else(|_| [DRIVERS, GPU_DRIVERS].concat().join(","));
    let mut wanted: Vec<String> = vec![String::from("emul.ko"), String::from("probe.ko")];
    wanted.extend(builtin.split(',').filter(|n| !n.is_empty()).map(|n| format!("{n}.ko")));
    let nvidia = std::env::var("DERP_LX_NVIDIA").ok().filter(|p| !p.is_empty());
    let extra = nvidia.iter().flat_map(|folder| NVIDIA_DRIVERS.iter().map(move |name| (folder, format!("{name}.ko"))));
    for (folder, name) in wanted.iter().map(|name| (&from, name.clone())).chain(extra) {
        let module = PathBuf::from(folder).join(&name);
        println!("cargo:rerun-if-changed={}", module.display());
        let copied = std::fs::copy(&module, out.join(&name));
        assert!(copied.is_ok(), "{} is missing: run `derptool lxbuild` (or lx/build.sh)", module.display());
    }
    let mut list = String::from("pub static BUILTIN: &[(&str, &[u8])] = &[\n");
    let embedded =
        builtin.split(',').filter(|n| !n.is_empty()).chain(nvidia.iter().flat_map(|_| NVIDIA_DRIVERS.iter().copied()));
    for name in embedded {
        list += &format!("    (\"{name}.ko\", include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{name}.ko\"))),\n");
    }
    list += "];\n";
    let key = std::env::var("DERP_DRIVER_KEY").unwrap_or_else(|_| String::from("lx/driver-key.bin"));
    println!("cargo:rerun-if-changed={key}");
    let key = std::fs::read(&key).unwrap_or_default();
    std::fs::write(out.join("driver-key.bin"), key).expect("cannot write the key");
    list += "pub static DRIVER_KEY: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/driver-key.bin\"));\n";
    let serial: u64 = std::env::var("DERP_DRIVER_MIN_SERIAL").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
    list += &format!("pub const MIN_SERIAL: u64 = {serial};\n");
    std::fs::write(out.join("lx_builtin.rs"), list).expect("cannot write the module list");
}
