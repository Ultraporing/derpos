//! A copy of a Windows program whose thread local storage directory names an address in the kernel's memory as the
//! place for the module's index. The address is not relocated, so it stays what it says.

/// In the physical map, which every program's page tables hold (for the kernel only) in huge pages.
const KERNEL_ADDRESS: u64 = 0xFFFF_8000_0010_0000;

/// The forged copy of a PE32+ `program`, or None if it has no thread local storage directory.
pub fn forge(program: &[u8]) -> Option<Vec<u8>> {
    let mut out = program.to_vec();
    let number = |d: &[u8], at: usize, n: usize| {
        d.get(at..at + n).map(|b| b.iter().rev().fold(0u64, |value, &b| value << 8 | u64::from(b)) as usize)
    };
    let pe = number(&out, 0x3C, 4)?;
    let count = number(&out, pe + 6, 2)?;
    let optional = pe + 24;
    let table = optional + number(&out, pe + 20, 2)?;
    let at = |d: &[u8], rva: usize| {
        (0..count).find_map(|i| {
            let section = table + 40 * i;
            let (start, size) = (number(d, section + 12, 4)?, number(d, section + 16, 4)?);
            let inside = (start..start + size).contains(&rva);
            inside.then(|| number(d, section + 20, 4).map(|file| file + rva - start)).flatten()
        })
    };
    // data directories: 5 the base relocations, 9 thread local storage
    let directory = |d: &[u8], n: usize| number(d, optional + 112 + 8 * n, 4).filter(|&rva| rva != 0);
    let index = directory(&out, 9)? + 16;
    let field = at(&out, index)?;
    let mut block = at(&out, directory(&out, 5)?)?;
    let end = block + number(&out, optional + 112 + 8 * 5 + 4, 4)?;
    while block < end {
        let (page, length) = (number(&out, block, 4)?, number(&out, block + 4, 4)?);
        if length < 8 {
            break;
        }
        for entry in (block + 8..block + length).step_by(2) {
            let value = number(&out, entry, 2)?;
            if value >> 12 != 0 && page + (value & 0xFFF) == index {
                out.get_mut(entry..entry + 2)?.fill(0); // padding: nothing is added to the field
            }
        }
        block += length;
    }
    out.get_mut(field..field + 8)?.copy_from_slice(&KERNEL_ADDRESS.to_le_bytes());
    Some(out)
}
