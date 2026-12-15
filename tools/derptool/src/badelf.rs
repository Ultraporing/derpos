//! Hostile ELF64 files for the loader checks of the regression test.

const MAGIC: &[u8] = b"\x7fELF\x02\x01\x01";
const INTERPRETER: &[u8] = b"XBADLD.SO\0";

/// The ELF64 header of a position independent x86-64 file with `count` program headers at `headers`.
fn header(headers: u64, count: u16, entry: u64) -> Vec<u8> {
    let mut file = MAGIC.to_vec();
    file.resize(64, 0);
    file[16..18].copy_from_slice(&3u16.to_le_bytes()); // ET_DYN
    file[18..20].copy_from_slice(&0x3Eu16.to_le_bytes());
    file[24..32].copy_from_slice(&entry.to_le_bytes());
    file[32..40].copy_from_slice(&headers.to_le_bytes());
    file[54..56].copy_from_slice(&56u16.to_le_bytes());
    file[56..58].copy_from_slice(&count.to_le_bytes());
    file
}

fn program_header(kind: u32, offset: u64, size: u64) -> Vec<u8> {
    let mut out = [kind.to_le_bytes(), 5u32.to_le_bytes()].concat(); // flags: read, execute
    for value in [offset, 0, 0, size, size, 0x1000] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

/// A sound program that asks for the interpreter `XBADLD.SO`.
pub fn program() -> Vec<u8> {
    let name_at = 64 + 2 * 56;
    let size = name_at + INTERPRETER.len() as u64;
    let mut file = header(64, 2, 0x40);
    file.extend(program_header(3, name_at, INTERPRETER.len() as u64)); // PT_INTERP
    file.extend(program_header(1, 0, size)); // PT_LOAD
    file.extend_from_slice(INTERPRETER);
    file
}

/// An interpreter whose program header table lies at the end of the address space.
pub fn interpreter() -> Vec<u8> {
    header(u64::MAX, 1, 0)
}
