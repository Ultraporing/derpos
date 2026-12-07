//! NTFS fixtures.

use super::*;

pub fn ntfs_files(dir: &Path) -> R<()> {
    put(dir, "old", &b"old content\n".repeat(5000))?;
    put(dir, "new", &b"NEW CONTENT\n".repeat(5000))?;
    put(dir, "short", &b"short\n".repeat(500))?;
    put(dir, "long", &vec![b'L'; 61000])?;
    put(dir, "huge", &range256(2000))?;
    put(dir, "small", b"tiny file\n")
}
