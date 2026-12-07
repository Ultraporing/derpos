//! derptool mbrwrap <fs.img> <disk.img>: puts a filesystem image into a disk image with an MBR, as partition 1
//! (type 0x07, start sector 2048). Byte-identical to the former tools/mbrwrap.py. Refuses to overwrite.

use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};

const START: u64 = 2048; // sectors

pub fn run(args: &[String]) -> i32 {
    if args.len() != 2 {
        eprintln!("usage: derptool mbrwrap <filesystem.img> <disk.img>   (refuses to overwrite)");
        return 2;
    }
    match wrap(&args[0], &args[1]) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("mbrwrap: {e}");
            1
        }
    }
}

fn wrap(src: &str, dst: &str) -> std::io::Result<()> {
    let mut input = std::fs::File::open(src)?;
    let len = input.metadata()?.len();
    let sectors = (len / 512) as u32;
    let mut mbr = [0u8; 512];
    // status 0, CHS 0, type 7, CHS 0, first sector, sector count (little endian)
    mbr[450] = 0x07;
    mbr[454..458].copy_from_slice(&(START as u32).to_le_bytes());
    mbr[458..462].copy_from_slice(&sectors.to_le_bytes());
    mbr[510] = 0x55;
    mbr[511] = 0xaa;
    let mut out = OpenOptions::new().write(true).create_new(true).open(dst)?;
    out.write_all(&mbr)?;
    out.seek(SeekFrom::Start(START * 512))?;
    std::io::copy(&mut input, &mut out)?;
    Ok(())
}
