//! HFS+ fixtures.

use super::*;

pub fn hfsplus_read(dir: &Path) -> R<()> {
    put(dir, "small.txt", b"tiny hfs+ file")?;
    put(dir, "medium.bin", &range256(300))?;
    interleaved(dir, 300, &mut |i, a| vec![(i % if a { 251 } else { 241 }) as u8; 4096])?;
    mkdir(dir, "few")?;
    mkdir(dir, "many")?;
    for i in 0..5 {
        put(dir, &format!("few/f{i}"), b"x")?;
    }
    fill_dir(dir, "many", 1500, b"y")
}
