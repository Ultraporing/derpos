//! XFS fixtures.

use super::*;

pub fn xfs_read(dir: &Path) -> R<()> {
    put(dir, "small.txt", b"tiny xfs file")?;
    put(dir, "medium.bin", &range256(300))?;
    interleaved(dir, 400, &mut |i, a| vec![(i % if a { 251 } else { 241 }) as u8; 4096])?;
    mkdir(dir, "few")?;
    mkdir(dir, "many")?;
    mkdir(dir, "huge")?;
    for i in 0..5 {
        put(dir, &format!("few/f{i}"), b"x")?;
    }
    fill_dir(dir, "many", 300, b"y")?;
    fill_dir(dir, "huge", 3000, b"z")?;
    symlink("small.txt", &dir.join("link"))
}

fn xfs_old() -> Vec<u8> {
    b"old content\n".repeat(3300) // 39600 bytes, 10 blocks
}

pub fn xfs_write(dir: &Path) -> R<()> {
    put(dir, "target.bin", &xfs_old())?;
    put(dir, "shrink.bin", &xfs_old())?;
    put(dir, "regrow.bin", &vec![b'r'; 20000])?;
    put(dir, "toobig.bin", &vec![b'b'; 100000])?;
    put(dir, "tiny.txt", b"tiny")?;
    put(dir, "new.bin", &b"NEW CONTENT\n".repeat(3300))?;
    put(dir, "short.bin", &b"short\n".repeat(800))?;
    put(dir, "mid.bin", &vec![b'm'; 14000])
}

pub fn xfs_verify(dir: &Path) -> R<()> {
    let read = |n: &str| io(fs::read(dir.join(n)));
    let new = b"NEW CONTENT\n".repeat(3300);
    let short = b"short\n".repeat(800);
    let checks: [(&str, &[u8]); 8] = [
        ("made/note.txt", b"hello"),
        ("target.bin", &new),
        ("shrink.bin", &short),
        ("regrow.bin", &vec![b'm'; 14000]),
        ("tiny.txt", &vec![b'b'; 100000]),
        ("toobig.bin", &vec![b'b'; 100000]),
        ("new.bin", &new),
        ("short.bin", &short),
    ];
    for (n, want) in checks {
        if read(n)? != want {
            return Err(format!("{n} differs from the expected contents"));
        }
    }
    if dir.join("made/gone.bin").exists() || dir.join("made/inner").exists() {
        return Err("removed names are still there".into());
    }
    println!("XFS writing ok");
    Ok(())
}
