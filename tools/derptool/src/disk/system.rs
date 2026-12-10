//! `derptool sysdisk`: a disk image in the layout of #62 (docs/install.md). Partition 1 is a small FAT32 EFI system
//! partition with only the loader `EFI/BOOT/BOOTX64.EFI` (as `bootstick` makes it, no QEMU needed); partition 2 is
//! the system volume: DerpFS, GPT type DerpFS, GPT name and label `DSystem`, holding `derpos.conf`, `derpos.users`,
//! `drivers/`, start scripts and user data.
//!
//!     derptool sysdisk <img> <BOOTX64.EFI> [drivers=<folder>] [HOSTFILE=/path ...]
//!
//! A new image gets both partitions; the files go to DSystem (`drivers=` puts every file of the folder into
//! `/drivers/`). An existing image only gets the new kernel on its ESP: DSystem with settings and accounts stays.

use super::common::*;
use std::io::{Read, Seek, SeekFrom, Write};

const GPT_ESP: &str = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B";
pub const SYSTEM_NAME: &str = "DSystem";

/// Sets the type (if given) and the name (if given) of GPT entry `part` (1-based) in both tables, fixing the CRCs.
pub fn set_entry(path: &str, part: usize, kind: Option<&str>, name: Option<&str>) -> R<()> {
    let mut f =
        io(std::fs::OpenOptions::new().read(true).write(true).open(path)).map_err(|e| format!("{path}: {e}"))?;
    let mut primary = [0u8; 512];
    io(f.seek(SeekFrom::Start(512)))?;
    io(f.read_exact(&mut primary))?;
    if &primary[..8] != b"EFI PART" {
        return Err(format!("{path}: no GPT"));
    }
    for lba in [1u64, g64(&primary, 32)] {
        let mut h = [0u8; 512];
        io(f.seek(SeekFrom::Start(lba * 512)))?;
        io(f.read_exact(&mut h))?;
        let (size, table, count, esize) =
            (g32(&h, 12) as usize, g64(&h, 72), g32(&h, 80) as usize, g32(&h, 84) as usize);
        if !(92..=512).contains(&size) || esize < 128 || part == 0 || part > count {
            return Err(format!("{path}: unexpected GPT header"));
        }
        let mut entries = vec![0u8; count * esize];
        io(f.seek(SeekFrom::Start(table * 512)))?;
        io(f.read_exact(&mut entries))?;
        let e = &mut entries[(part - 1) * esize..part * esize];
        if let Some(kind) = kind {
            e[..16].copy_from_slice(&Uuid::parse(kind).bytes_le());
        }
        if let Some(name) = name {
            e[56..128].fill(0);
            for (i, unit) in name.encode_utf16().take(36).enumerate() {
                p16(e, 56 + i * 2, unit);
            }
        }
        io(f.seek(SeekFrom::Start(table * 512)))?;
        io(f.write_all(&entries))?;
        p32(&mut h, 88, crc32(&entries));
        p32(&mut h, 16, 0);
        let c = crc32(&h[..size]);
        p32(&mut h, 16, c);
        io(f.seek(SeekFrom::Start(lba * 512)))?;
        io(f.write_all(&h))?;
    }
    Ok(())
}

pub fn run(args: &[String]) -> R<i32> {
    let [path, efi, rest @ ..] = args else {
        return Err("usage: sysdisk <img> <BOOTX64.EFI> [drivers=<folder>] [HOSTFILE=/path ...]".into());
    };
    let fresh = !std::path::Path::new(path).exists();
    let mut format = vec!["format".to_string(), path.clone(), "2".into(), "--set-type".into()];
    format.extend(["--label".to_string(), SYSTEM_NAME.into()]);
    for word in rest {
        if let Some(dir) = word.strip_prefix("drivers=") {
            let mut names: Vec<_> = io(std::fs::read_dir(dir))?.flatten().filter(|e| e.path().is_file()).collect();
            names.sort_by_key(|e| e.file_name());
            for entry in names {
                let name = entry.file_name().to_string_lossy().into_owned();
                format.extend(["--add".to_string(), format!("{}=/drivers/{name}", entry.path().display())]);
            }
        } else if word.contains("=/") {
            format.extend(["--add".to_string(), word.clone()]);
        } else {
            return Err(format!("{word}: expected HOSTFILE=/path or drivers=<folder>"));
        }
    }
    // the ESP with the kernel (an existing image: only the kernel is replaced)
    super::bootstick::run(&[path.clone(), efi.clone()])?;
    if !fresh {
        println!("{path}: kernel replaced, DSystem kept");
        return Ok(0);
    }
    let made = super::mkderpfs::run(&format).and_then(|_| {
        set_entry(path, 1, Some(GPT_ESP), Some("EFI system partition"))?;
        set_entry(path, 2, None, Some(SYSTEM_NAME))
    });
    if let Err(e) = made {
        let _ = std::fs::remove_file(path); // half an install is no install
        return Err(e);
    }
    println!("created {path}: ESP (loader only) + DerpFS system volume {SYSTEM_NAME}");
    Ok(0)
}
