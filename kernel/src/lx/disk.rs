//! Driver modules from the boot volume. `/drivers/manifest.txt` lists serial, size and SHA-256 of each module and
//! `/drivers/manifest.sig` is the signature of the owner's key (RSASSA-PKCS1-v1_5, SHA-256; the public key is built
//! into the kernel image, `build.rs`). A module is used only if the manifest verifies, its serial is not below the
//! kernel's minimum (an older set with a known hole cannot be put back) and size and hash of the file match.
//! Anything else is ignored with a message. Module code runs with all rights of the kernel: nothing unsigned loads.

use crate::crypto::hash::Hash;
use crate::crypto::rsa;
use crate::println;
use alloc::string::String;
use alloc::vec::Vec;

include!(concat!(env!("OUT_DIR"), "/lx_builtin.rs"));

const MAX_MANIFEST: usize = 16 * 1024;
const MAX_MODULE: usize = 4 << 20;
const MAX_MODULES: usize = 16;
const EXPONENT: [u8; 3] = [1, 0, 1];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| alloc::format!("{b:02x}")).collect()
}

/// A module file name: lower case letters, digits and `_`, then `.ko`; never a path.
fn valid_name(name: &str) -> bool {
    name.strip_suffix(".ko").is_some_and(|n| {
        !n.is_empty() && n.len() <= 32 && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    })
}

/// The modules of a manifest, each read through `read` and checked: (name, bytes).
fn modules(
    manifest: &[u8],
    signature: &[u8],
    key: &[u8],
    read: &mut dyn FnMut(&str) -> Option<Vec<u8>>,
) -> Vec<(String, Vec<u8>)> {
    let digest = Hash::Sha256.digest(manifest);
    if key.is_empty() || !rsa::verify_pkcs1(key, &EXPONENT, Hash::Sha256.prefix(), &digest, signature) {
        println!("drivers: the manifest is not signed by the key of this kernel, nothing loaded from disk");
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
    for line in lines.take(MAX_MODULES) {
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
        match read(name) {
            Some(file) if file.len() == size && hex(&Hash::Sha256.digest(&file)) == sha => {
                found.push((String::from(name), file))
            }
            _ => println!("drivers: {name}: missing or not what the manifest says"),
        }
    }
    found
}

/// The verified modules of `/drivers/` on the boot volume.
pub fn verified() -> Vec<(String, Vec<u8>)> {
    let read = crate::settings::read_boot_file;
    let (Some(manifest), Some(signature)) = (read("drivers/manifest.txt"), read("drivers/manifest.sig")) else {
        return Vec::new();
    };
    if manifest.len() > MAX_MANIFEST || signature.len() > 1024 {
        return Vec::new();
    }
    modules(&manifest, &signature, DRIVER_KEY, &mut |name| read(&alloc::format!("drivers/{name}")))
}
