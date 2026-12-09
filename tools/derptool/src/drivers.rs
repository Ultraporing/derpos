//! `derptool drivers keygen <dir>` and `derptool drivers sign <key> <module dir> <out dir> <serial>`: the signing side
//! of the Linux driver modules that the kernel loads from the boot volume (docs/linux-drivers.md). The key stays with
//! its owner (offline); only its public half, `driver-key.bin` (the RSA modulus, exponent 65537), goes into the kernel
//! image (`kernel/lx/driver-key.bin` or `DERP_DRIVER_KEY`). A manifest lists serial, size and SHA-256 of every
//! module and is signed as a whole (RSASSA-PKCS1-v1_5, SHA-256), so that a module is loaded only if its hash is
//! in a manifest that the key signed. Needs openssl (`OPENSSL` names it), for key and signature only.

use std::fs;
use std::path::Path;
use std::process::Command;

type R<T> = Result<T, String>;

fn openssl(args: &[&str]) -> R<String> {
    let program = std::env::var("OPENSSL").unwrap_or_else(|_| "openssl".into());
    let mut command = Command::new(&program);
    crate::driver::no_window(&mut command);
    let out = command.args(args).output().map_err(|e| format!("cannot run {program}: {e}"))?;
    if !out.status.success() {
        return Err(format!("openssl {}: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&out.stderr)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn hex(text: &str) -> R<Vec<u8>> {
    let text = text.trim();
    if text.len() % 2 != 0 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(String::from("bad hex"));
    }
    (0..text.len() / 2).map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).map_err(|e| e.to_string())).collect()
}

/// The `alias=` strings of the `.modinfo` section of a module (ELF64): the devices it serves.
fn aliases(file: &[u8]) -> Vec<String> {
    let le =
        |at: usize, n: usize| file.get(at..at + n).map(|b| b.iter().rev().fold(0usize, |v, &x| v << 8 | x as usize));
    let section = |i: usize| -> Option<(usize, usize, usize)> {
        let at = le(0x28, 8)? + i * le(0x3A, 2)?;
        Some((le(at, 4)?, le(at + 0x18, 8)?, le(at + 0x20, 8)?))
    };
    let (Some(count), Some(names)) = (le(0x3C, 2), le(0x3E, 2)) else { return Vec::new() };
    let Some((_, names_at, names_size)) = section(names) else { return Vec::new() };
    let mut out = Vec::new();
    for i in 0..count {
        let Some((name, at, size)) = section(i) else { continue };
        let label = file.get(names_at + name..names_at + names_size).unwrap_or(&[]);
        if label.starts_with(b".modinfo\0") {
            for entry in file.get(at..at + size).unwrap_or(&[]).split(|&b| b == 0) {
                if let Some(alias) = entry.strip_prefix(b"alias=") {
                    out.push(String::from_utf8_lossy(alias).into_owned());
                }
            }
        }
    }
    out
}

fn keygen(dir: &Path) -> R<()> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let key = dir.join("driver.key");
    if key.exists() {
        return Err(format!("{} exists: a key is never replaced", key.display()));
    }
    openssl(&["genrsa", "-out", &key.to_string_lossy(), "3072"])?;
    let modulus = openssl(&["rsa", "-in", &key.to_string_lossy(), "-noout", "-modulus"])?;
    let bytes = hex(modulus.trim().strip_prefix("Modulus=").ok_or("no modulus")?)?;
    fs::write(dir.join("driver-key.bin"), &bytes).map_err(|e| e.to_string())?;
    println!("{}: keep this file offline and out of the repository", key.display());
    println!("{}: the public key, for kernel/lx/driver-key.bin", dir.join("driver-key.bin").display());
    Ok(())
}

fn sign(key: &Path, modules: &Path, out: &Path, serial: u64) -> R<()> {
    fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let mut names: Vec<String> = fs::read_dir(modules)
        .map_err(|e| format!("{}: {e}", modules.display()))?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(".ko") && n != "emul.ko" && n != "probe.ko")
        .collect();
    names.sort();
    let mut manifest = format!("derpos-drivers 1\nserial {serial}\n");
    for name in &names {
        let from = modules.join(name);
        let line = openssl(&["dgst", "-sha256", "-r", &from.to_string_lossy()])?;
        let digest = line.split_whitespace().next().ok_or("no digest")?;
        let size = fs::metadata(&from).map_err(|e| e.to_string())?.len();
        manifest += &format!("module {name} {size} {digest}\n");
        let file = fs::read(&from).map_err(|e| e.to_string())?;
        for alias in aliases(&file) {
            manifest += &format!("alias {name} {alias}\n");
        }
        fs::copy(&from, out.join(name)).map_err(|e| e.to_string())?;
    }
    let (text, signature) = (out.join("manifest.txt"), out.join("manifest.sig"));
    fs::write(&text, &manifest).map_err(|e| e.to_string())?;
    openssl(&[
        "dgst",
        "-sha256",
        "-sign",
        &key.to_string_lossy(),
        "-out",
        &signature.to_string_lossy(),
        &text.to_string_lossy(),
    ])?;
    println!("{} modules, serial {serial}: copy {} to /drivers/ of the boot volume", names.len(), out.display());
    Ok(())
}

pub fn run(args: &[String]) -> i32 {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match a.as_slice() {
        ["keygen", dir] => keygen(Path::new(dir)),
        ["sign", key, modules, out, serial] => match serial.parse() {
            Ok(serial) => sign(Path::new(key), Path::new(modules), Path::new(out), serial),
            Err(_) => Err(String::from("the serial is a number")),
        },
        _ => Err(String::from("usage: derptool drivers keygen <dir> | sign <key> <module dir> <out dir> <serial>")),
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}
