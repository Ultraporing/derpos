//! Two DLLs that import from each other, one of them broken: copies of `testdll.dll`, which imports from itself. The
//! loader sees that `zbroken.dll` is broken (its thread local storage ends before it starts) only after its imports
//! were filled, and by then `zbrpeer.dll` is loaded against it.
//! The names start with z: files that sort first on the stick would move the entries the desktop tests click on.

const OLD: &[u8] = b"testdll.dll";
const BROKEN: &[u8] = b"zbroken.dll";
const PARTNER: &[u8] = b"zbrpeer.dll";

/// `dll` with every mention of its own name (its import) turned into `name`; None if there is none.
fn importing(dll: &[u8], name: &[u8]) -> Option<Vec<u8>> {
    let mut out = dll.to_vec();
    let found: Vec<usize> = (0..dll.len().checked_sub(OLD.len())? + 1).filter(|&i| dll[i..].starts_with(OLD)).collect();
    found.iter().for_each(|&i| out[i..i + name.len()].copy_from_slice(name));
    (!found.is_empty()).then_some(out)
}

/// The file offset of the TLS directory.
fn tls_directory(dll: &[u8]) -> Option<usize> {
    let word = |at: usize| Some(u32::from_le_bytes(dll.get(at..at + 4)?.try_into().ok()?) as usize);
    let pe = word(0x3C)?;
    let (count, optional) = (word(pe + 6)? & 0xFFFF, pe + 24);
    let sections = optional + (word(pe + 20)? & 0xFFFF);
    let tls = word(optional + 184).filter(|&tls| tls != 0)?;
    (0..count).map(|i| sections + i * 40).find_map(|s| {
        let (start, size, raw) = (word(s + 12)?, word(s + 16)?, word(s + 20)?);
        (start..start + size).contains(&tls).then(|| tls - start + raw)
    })
}

/// `zbroken.dll` and `zbrpeer.dll`, made from `testdll.dll`.
pub fn pair(testdll: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut broken = importing(testdll, PARTNER)?;
    let at = tls_directory(&broken)?;
    let start = u64::from_le_bytes(broken.get(at..at + 8)?.try_into().ok()?);
    broken.get_mut(at + 8..at + 16)?.copy_from_slice(&start.checked_sub(1)?.to_le_bytes());
    Some((broken, importing(testdll, BROKEN)?))
}

#[cfg(test)]
mod tests {
    use super::pair;

    #[test]
    fn a_file_that_does_not_import_from_itself_gives_no_pair() {
        assert!(pair(b"MZ").is_none());
        assert!(pair(b"MZ testdll.dll").is_none());
    }
}
