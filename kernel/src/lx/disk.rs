//! Driver modules from the boot volume. `/drivers/manifest.txt` lists serial, size and SHA-256 of each module and
//! `/drivers/manifest.sig` is the signature of the owner's key (RSASSA-PKCS1-v1_5, SHA-256; the public key is built
//! into the kernel image, `build.rs`). A module is used only if the manifest verifies, its serial is not below the
//! kernel's minimum (an older set with a known hole cannot be put back) and size and hash of the file match.
//! Anything else is ignored with a message. Module code runs with all rights of the kernel: nothing unsigned loads.
//!
//! The manifest also lists, per module, the device names it serves (`alias <module> <pattern>`, from the module's
//! `MODULE_DEVICE_TABLE`, e.g. `pci:v00008086d0000100Esv*sd*bc*sc*i*`). A module is loaded only if one of its
//! patterns fits a device that is in the machine: code for hardware that is not there does not run. The modules built
//! into the image carry their names in `.modinfo`; `builtin` applies the same rule to those that serve PCI only.

use super::{gpu, load};
use crate::crypto::hash::Hash;
use crate::crypto::rsa;
use crate::println;
use alloc::string::String;
use alloc::vec::Vec;

include!(concat!(env!("OUT_DIR"), "/lx_builtin.rs"));

/// The built-in module of this name (without `.ko`), if the image has it.
pub fn image(name: &str) -> Option<&'static [u8]> {
    BUILTIN.iter().find(|(n, _)| n.strip_suffix(".ko") == Some(name)).map(|m| m.1)
}

const MAX_MANIFEST: usize = 256 * 1024;
const MAX_ALIASES: usize = 2000;
const MAX_MODULE: usize = 64 << 20;
const MAX_MODULES: usize = 256;
/// Interface descriptors of one USB device that are looked at.
const MAX_INTERFACES: usize = 64;
const EXPONENT: [u8; 3] = [1, 0, 1];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| alloc::format!("{b:02x}")).collect()
}

/// A module file name: lower case letters, digits, `_` and `-`, then `.ko`; never a path.
fn valid_name(name: &str) -> bool {
    name.strip_suffix(".ko").is_some_and(|n| {
        !n.is_empty()
            && n.len() <= 32
            && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    })
}

/// The modules of a manifest, each read through `read` and checked: (name, bytes).
/// Does `text` fit `pattern`, in which `*` is any run of characters and `?` any one?
pub fn glob(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t, mut star, mut mark) = (0, 0, usize::MAX, 0);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == b'?' || pattern[p] == text[t]) {
            (p, t) = (p + 1, t + 1);
        } else if p < pattern.len() && pattern[p] == b'*' {
            (star, mark) = (p, t);
            p += 1;
        } else if star != usize::MAX {
            mark += 1;
            (p, t) = (star + 1, mark);
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

/// The names of the devices in the machine: PCI, and the USB devices that no DerpOS driver has (none before the
/// USB controllers are up).
fn devices() -> Vec<String> {
    let mut names = Vec::new();
    crate::pci::for_each(|f| names.push(f.modalias()));
    for (descriptor, config) in crate::usb::lx::left() {
        usb_names(&descriptor, &config, &mut names);
    }
    names
}

/// Linux's names of a USB device, one for each interface (setting) of its configuration. Both descriptors are the
/// device's own words: lengths that do not add up end the walk.
fn usb_names(device: &[u8; 18], config: &[u8], names: &mut Vec<String>) {
    let word = |at: usize| u16::from_le_bytes([device[at], device[at + 1]]);
    let mut at = 0;
    let mut found = 0;
    while at + 2 <= config.len() && found < MAX_INTERFACES {
        let length = config[at] as usize;
        let Some(d) = config.get(at..at + length).filter(|d| d.len() >= 2) else { break };
        if d[1] == 4 && d.len() >= 9 {
            names.push(alloc::format!(
                "usb:v{:04X}p{:04X}d{:04X}dc{:02X}dsc{:02X}dp{:02X}ic{:02X}isc{:02X}ip{:02X}in{:02X}",
                word(8),
                word(10),
                word(12),
                device[4],
                device[5],
                device[6],
                d[5],
                d[6],
                d[7],
                d[2]
            ));
            found += 1;
        }
        at += length;
    }
}

/// Is a driver with these names for hardware that is not in the machine? Only one that names PCI devices can be told:
/// USB devices come and go, and a module without names says nothing about its hardware. Device tree names (`of:`,
/// which some PCI drivers carry as well) never fit: a PC that starts through UEFI has no device tree here.
fn absent(aliases: &[&[u8]], devices: &[String]) -> bool {
    aliases.iter().any(|a| a.starts_with(b"pci:"))
        && aliases.iter().all(|a| a.starts_with(b"pci:") || a.starts_with(b"of:"))
        && !aliases.iter().any(|a| devices.iter().any(|d| glob(a, d.as_bytes())))
}

/// The built-in network modules without those for hardware that is not here: (name, bytes).
pub fn builtin() -> Vec<(&'static str, &'static [u8])> {
    let devices = devices();
    let mut found = BUILTIN.to_vec();
    found.retain(|(name, _)| !gpu::owns(name));
    let all = found.len();
    found.retain(|(_, file)| !load::aliases(file).is_some_and(|a| absent(&a, &devices)));
    let left = all - found.len();
    if left > 0 {
        println!("drivers: {left} of {all} built-in Linux drivers have no device here, not loaded");
    }
    found
}

fn signed(manifest: &[u8], signature: &[u8], key: &[u8]) -> bool {
    let digest = Hash::Sha256.digest(manifest);
    !key.is_empty() && rsa::verify_pkcs1(key, &EXPONENT, Hash::Sha256.prefix(), &digest, signature)
}

fn serial_of(manifest: &[u8]) -> Option<u64> {
    let text = core::str::from_utf8(manifest).ok()?;
    text.lines().take(2).find_map(|l| l.strip_prefix("serial ").and_then(|s| s.trim().parse().ok()))
}

fn modules(
    manifest: &[u8],
    signature: &[u8],
    key: &[u8],
    devices: &[String],
    wanted: &dyn Fn(&str, bool) -> bool,
    read: &mut dyn FnMut(&str) -> Option<Vec<u8>>,
) -> Vec<(String, Vec<u8>)> {
    if !signed(manifest, signature, key) {
        println!("drivers: the manifest is not signed by the key of this kernel, nothing loaded");
        return Vec::new();
    }
    let Ok(text) = core::str::from_utf8(manifest) else { return Vec::new() };
    let mut lines = text.lines();
    let serial = lines
        .by_ref()
        .take(2)
        .filter_map(|l| l.strip_prefix("serial ").and_then(|s| s.trim().parse::<u64>().ok()))
        .next();
    if !text.starts_with("derpos-drivers 1\n") || serial.is_none_or(|s| s < MIN_SERIAL) {
        println!("drivers: the manifest is of a version or serial this kernel does not accept");
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut aliases: Vec<(&str, &str)> = Vec::new();
    let lines: Vec<&str> = lines.collect();
    for line in lines.iter().take(MAX_ALIASES + MAX_MODULES) {
        if let Some(rest) = line.strip_prefix("alias ") {
            if let Some((name, pattern)) = rest.split_once(' ') {
                let plain = pattern.len() <= 160 && pattern.bytes().all(|b| b.is_ascii_graphic());
                if valid_name(name) && plain && aliases.len() < MAX_ALIASES {
                    aliases.push((name, pattern));
                }
            }
        }
    }
    for line in lines.iter().filter(|l| l.starts_with("module ")).take(MAX_MODULES) {
        let mut word = line.split_whitespace();
        let (Some("module"), Some(name), Some(size), Some(sha), None) =
            (word.next(), word.next(), word.next().and_then(|s| s.parse::<usize>().ok()), word.next(), word.next())
        else {
            continue;
        };
        if !valid_name(name) || size == 0 || size > MAX_MODULE {
            println!("drivers: {name}: refused in the manifest");
            continue;
        }
        let fits = aliases
            .iter()
            .any(|(module, pattern)| *module == name && devices.iter().any(|d| glob(pattern.as_bytes(), d.as_bytes())));
        if !wanted(name, fits) {
            continue;
        }
        match read(name) {
            Some(file) if file.len() == size && hex(&Hash::Sha256.digest(&file)) == sha => {
                found.push((String::from(name), file))
            }
            _ => println!("drivers: {name}: missing or not what the manifest says"),
        }
    }
    found
}

/// The verified modules of `/drivers/` on the boot volume that are not among those `loaded` already and serve a device
/// here (the GPU drivers are loaded on their own, `verified_named`).
pub fn verified(loaded: &[String]) -> Vec<(String, Vec<u8>)> {
    let read = crate::settings::read_boot_file;
    let (Some(manifest), Some(signature)) = (read("drivers/manifest.txt"), read("drivers/manifest.sig")) else {
        return Vec::new();
    };
    if manifest.len() > MAX_MANIFEST || signature.len() > 1024 {
        return Vec::new();
    }
    let new = |name: &str, fits: bool| fits && !gpu::owns(name) && !loaded.iter().any(|l| l == name);
    modules(&manifest, &signature, DRIVER_KEY, &devices(), &new, &mut |name| read(&alloc::format!("drivers/{name}")))
}

/// The verified modules of `/drivers/` that have one of `names`: a set that is loaded as a whole (`gpu`), whose
/// members do not all name a device.
pub fn verified_named(names: &[&str]) -> Vec<(String, Vec<u8>)> {
    let read = crate::settings::read_boot_file;
    let (Some(manifest), Some(signature)) = (read("drivers/manifest.txt"), read("drivers/manifest.sig")) else {
        return Vec::new();
    };
    if manifest.len() > MAX_MANIFEST || signature.len() > 1024 {
        return Vec::new();
    }
    let named = |name: &str, _: bool| name.strip_suffix(".ko").is_some_and(|n| names.contains(&n));
    modules(&manifest, &signature, DRIVER_KEY, &devices(), &named, &mut |name| read(&alloc::format!("drivers/{name}")))
}

/// `drivers update <https-address>`: fetches `manifest.txt` and `manifest.sig` from the folder at the address,
/// checks them like a set from disk, fetches the modules that fit a device in this machine, checks size and hash and
/// writes them to `/drivers/` of the boot volume (modules first, then the manifest: an interrupted update leaves a
/// set that does not verify, which loads nothing). Only an encrypted address is used, and only a serial higher than
/// the installed one. Everything fetched is hostile until the signature and the hashes say otherwise.
pub fn update(base: &str) -> Result<String, String> {
    let base = base.trim_end_matches('/');
    if !base.starts_with("https://") {
        return Err(String::from("only an https:// address is used"));
    }
    if DRIVER_KEY.is_empty() {
        return Err(String::from("this kernel has no driver key, nothing can be verified"));
    }
    let get = |name: &str, limit: usize| crate::web::fetch(&alloc::format!("{base}/{name}"), limit);
    let manifest = get("manifest.txt", MAX_MANIFEST)?;
    let signature = get("manifest.sig", 1024)?;
    if !signed(&manifest, &signature, DRIVER_KEY) {
        return Err(String::from("the manifest is not signed by the key of this kernel"));
    }
    let serial = serial_of(&manifest).filter(|s| *s >= MIN_SERIAL).ok_or("the serial is too low")?;
    let read = crate::settings::read_boot_file;
    let installed = match (read("drivers/manifest.txt"), read("drivers/manifest.sig")) {
        (Some(m), Some(s)) if m.len() <= MAX_MANIFEST && signed(&m, &s, DRIVER_KEY) => serial_of(&m).unwrap_or(0),
        _ => 0,
    };
    if serial <= installed && installed != 0 {
        return Ok(alloc::format!("up to date (serial {installed})"));
    }
    let mut failed = false;
    let devices = devices();
    // the GPU drivers come as one set, for a machine that has a GPU they drive
    let has_gpu = devices.iter().any(|d| d.starts_with(gpu::DEVICE));
    let fits = |name: &str, fits: bool| if gpu::owns(name) { has_gpu } else { fits };
    let fetched = modules(&manifest, &signature, DRIVER_KEY, &devices, &fits, &mut |name| {
        let file = get(name, MAX_MODULE).ok();
        failed |= file.is_none();
        file
    });
    if failed {
        return Err(String::from("a module could not be fetched or is not what the manifest says; nothing installed"));
    }
    let mut names = String::new();
    for (name, file) in &fetched {
        crate::settings::write_boot_file(&alloc::format!("drivers/{name}"), file).map_err(String::from)?;
        names += &alloc::format!(" {name}");
    }
    crate::settings::write_boot_file("drivers/manifest.txt", &manifest).map_err(String::from)?;
    crate::settings::write_boot_file("drivers/manifest.sig", &signature).map_err(String::from)?;
    Ok(alloc::format!(
        "serial {serial} installed, modules:{}",
        if names.is_empty() { " none for this machine" } else { &names }
    ))
}

/// An ELF object that is nothing but a `.modinfo` section (which is also the section of the names).
fn modinfo_only(info: &[u8]) -> Vec<u8> {
    let mut file = alloc::vec![0u8; 64 + 2 * 64];
    file[..6].copy_from_slice(b"\x7fELF\x02\x01");
    (file[16], file[18], file[40], file[60], file[62]) = (1, 62, 64, 2, 1);
    let data = [b"\0.modinfo\0", info].concat();
    let (offset, size) = (file.len() as u64, data.len() as u64);
    // section 1: its name is at 1 of its own data
    file[128] = 1;
    file[128 + 24..128 + 32].copy_from_slice(&offset.to_le_bytes());
    file[128 + 32..128 + 40].copy_from_slice(&size.to_le_bytes());
    file.extend_from_slice(&data);
    file
}

fn usb_selftest() -> bool {
    let mut device = [0u8; 18];
    (device[8], device[9], device[10], device[11], device[13], device[4]) = (0x95, 0x0B, 0x90, 0x17, 1, 0xFF);
    // a configuration header, one interface, and a descriptor whose length runs past the end
    let config = [9, 2, 27, 0, 1, 1, 0, 0x80, 50, 9, 4, 2, 0, 0, 0xFF, 0xFF, 0, 0, 40, 4];
    let mut names = Vec::new();
    usb_names(&device, &config, &mut names);
    // a length of zero must not loop
    usb_names(&device, &[0, 4, 0, 0], &mut names);
    names == ["usb:v0B95p1790d0100dcFFdsc00dp00icFFiscFFip00in02"]
        && glob(b"usb:v0B95p1790d*dc*dsc*dp*icFFiscFFip00in*", names[0].as_bytes())
}

fn builtin_selftest() -> bool {
    let devices = [String::from("pci:v00008086d0000100Esv00001AF4sd00001100bc02sc00i00")];
    let (here, gone): (&[u8], &[u8]) = (b"pci:v00008086d0000100Esv*sd*bc*sc*i*", b"pci:v000010ECd*sv*sd*bc*sc*i*");
    let usb: &[u8] = b"usb:v0BDAp8153d*";
    let file = modinfo_only(b"license=GPL\0alias=pci:v000010ECd*sv*sd*bc*sc*i*\0alias=usb:v0BDAp8153d*\0");
    let cut = &file[..file.len() - 1];
    load::aliases(&file).is_some_and(|a| a == [gone, usb])
        && load::aliases(cut).is_none()
        && load::aliases(b"\x7fELF\x02\x01junk").is_none()
        && absent(&[gone], &devices)
        && !absent(&[gone, here], &devices)
        && !absent(&[usb], &devices)
        && !absent(&[gone, usb], &devices)
        && absent(&[gone, b"of:N*T*Cvia,velocity-vt6110"], &devices)
        && !absent(&[b"of:N*T*Cvia,velocity-vt6110"], &devices)
        && !absent(&[], &devices)
}

pub fn selftest() -> bool {
    let alias = b"pci:v00008086d0000100Esv*sd*bc*sc*i*";
    glob(alias, b"pci:v00008086d0000100Esv00001AF4sd00001100bc02sc00i00")
        && !glob(alias, b"pci:v00008086d0000100Fsv00001AF4sd00001100bc02sc00i00")
        && glob(b"a?c*", b"abcdef")
        && !glob(b"a?c", b"abcd")
        && glob(b"*", b"")
        && valid_name("e1000e.ko")
        && valid_name("via-rhine.ko")
        && !valid_name("../e1000e.ko")
        && builtin_selftest()
        && usb_selftest()
}
