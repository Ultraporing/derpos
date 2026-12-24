//! The sparse form of an image (tools/derptool/src/sparse.rs).

const MAGIC: &[u8; 8] = b"DSPARSE1";

/// `data` itself, or what it stands for.
pub fn open(data: Vec<u8>) -> Result<Vec<u8>, String> {
    if !data.starts_with(MAGIC) {
        return Ok(data);
    }
    let bad = || "damaged sparse image".to_string();
    let number = |at: usize, n: usize| {
        let mut bytes = [0; 8];
        bytes[..n].copy_from_slice(data.get(at..at + n).ok_or_else(bad)?);
        Ok::<u64, String>(u64::from_le_bytes(bytes))
    };
    let mut out = vec![0; number(8, 8)? as usize];
    let mut at = 16;
    while at < data.len() {
        let (first, count) = (number(at, 8)? as usize * 512, number(at + 8, 4)? as usize * 512);
        at += 12;
        let length = count.min(out.len().saturating_sub(first));
        out.get_mut(first..first + length).ok_or_else(bad)?.copy_from_slice(data.get(at..at + length).ok_or_else(bad)?);
        at += count;
    }
    Ok(out)
}
