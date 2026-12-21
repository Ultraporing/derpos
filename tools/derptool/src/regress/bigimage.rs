//! Big program images (#84): copies of a Windows program whose last section is longer in memory, so that the image
//! is bigger than the 64 MiB the loader once had room for. The extra part is zero data, like a big `.bss`.

/// Returns `program` with its last section (and the image) `extra` bytes longer in memory; None if it is no PE file.
pub fn grow(program: &[u8], extra: u32) -> Option<Vec<u8>> {
    let mut out = program.to_vec();
    let word = |d: &[u8], at: usize| d.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let pe = word(&out, 0x3C)? as usize;
    let count = out.get(pe + 6..pe + 8).map(|b| u16::from_le_bytes([b[0], b[1]]))? as usize;
    let optional = pe + 24;
    let optional_size = out.get(pe + 20..pe + 22).map(|b| u16::from_le_bytes([b[0], b[1]]))? as usize;
    let alignment = word(&out, optional + 32)?;
    // the section that ends last
    let (mut last, mut end) = (0, 0);
    for i in 0..count {
        let s = optional + optional_size + i * 40;
        let top = word(&out, s + 12)?.checked_add(word(&out, s + 8)?.max(word(&out, s + 16)?))?;
        if top >= end {
            (last, end) = (s, top);
        }
    }
    let virtual_size = word(&out, last + 8)?.checked_add(extra)?;
    out[last + 8..last + 12].copy_from_slice(&virtual_size.to_le_bytes());
    let image = (word(&out, last + 12)?.checked_add(virtual_size)?).div_ceil(alignment) * alignment;
    out[optional + 56..optional + 60].copy_from_slice(&image.to_le_bytes());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::grow;

    #[test]
    fn a_file_that_is_no_pe_file_is_not_changed() {
        assert!(grow(b"MZ nothing", 1 << 20).is_none());
    }
}
