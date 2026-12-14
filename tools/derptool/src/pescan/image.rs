//! Imports, exports and relocations read from a PE file as the loaded image would show them: what a section has
//! beyond its data is zero. The file is hostile input: every loop is bounded and every read checked.

use super::pecheck::{Header, IMPORT_DLLS, IMPORT_LIMIT, TLS_LIMIT, number};

const PAGE: u64 = 4096;

/// The byte at an address of the image, or None if nothing is mapped there.
fn byte(file: &[u8], header: &Header, rva: u64) -> Option<u8> {
    if rva < header.headers {
        return Some(file.get(rva as usize).copied().unwrap_or(0));
    }
    let s = header.sections.iter().find(|s| rva >= s.rva && rva - s.rva < s.length.next_multiple_of(PAGE))?;
    let at = rva - s.rva;
    if at < s.copy { file.get((s.raw + at) as usize).copied() } else { Some(0) }
}

fn read(file: &[u8], header: &Header, rva: u64, n: u64) -> Option<u64> {
    (0..n).rev().try_fold(0, |value, i| Some(value << 8 | u64::from(byte(file, header, rva.checked_add(i)?)?)))
}

/// A name in the image; control characters are replaced, the names are printed.
fn text(file: &[u8], header: &Header, rva: u64) -> Option<String> {
    let mut text = Vec::new();
    for k in 0..256 {
        match byte(file, header, rva.checked_add(k)?)? {
            0 => break,
            b => text.push(b),
        }
    }
    Some(String::from_utf8_lossy(&text).chars().map(|c| if c.is_control() { '?' } else { c }).collect())
}

/// Every DLL the image imports from and the functions; `#n` is an import by ordinal.
pub fn imports(file: &[u8], header: &Header) -> Result<Vec<(String, Vec<String>)>, &'static str> {
    const BAD: &str = "damaged PE file: the import table is broken";
    const MANY: &str = "too many imports";
    let mut list = Vec::new();
    let mut total = 0;
    for i in 0.. {
        if header.imports == 0 {
            break;
        }
        let at = header.imports + i * 20;
        let field = |n: u64| read(file, header, at + n, 4).ok_or(BAD);
        let (lookup, name, table) = (field(0)?, field(12)?, field(16)?);
        if name == 0 && table == 0 {
            break;
        }
        if i >= IMPORT_DLLS {
            return Err(MANY);
        }
        let dll = text(file, header, name).ok_or(BAD)?;
        let thunks = if lookup != 0 { lookup } else { table };
        let mut functions = Vec::new();
        loop {
            let value = read(file, header, thunks + functions.len() as u64 * 8, 8).ok_or(BAD)?;
            if value == 0 {
                break;
            }
            total += 1;
            if total > IMPORT_LIMIT {
                return Err(MANY);
            }
            functions.push(if value >> 63 != 0 {
                format!("#{}", value & 0xFFFF)
            } else {
                text(file, header, (value & 0x7FFF_FFFF) + 2).ok_or(BAD)?
            });
        }
        list.push((dll, functions));
    }
    Ok(list)
}

/// The names a DLL exports; forwarders are left out, as the loader does.
pub fn exports(file: &[u8], header: &Header) -> Vec<String> {
    let mut list = Vec::new();
    let optional = number(file, 0x3C, 4).map(|pe| pe + 24);
    let entry = |n: u64| optional.and_then(|o| number(file, o + n, 4)).unwrap_or(0);
    let (directory, size) = (entry(112), entry(116));
    if directory == 0 {
        return list;
    }
    let field = |n: u64| read(file, header, directory + n, 4).unwrap_or(0);
    let (count, functions, names, ordinals) = (field(24).min(IMPORT_LIMIT), field(28), field(32), field(36));
    for i in 0..count {
        let Some(name) = read(file, header, names + i * 4, 4).and_then(|n| text(file, header, n)) else { break };
        let ordinal = read(file, header, ordinals + i * 2, 2).unwrap_or(0);
        let function = read(file, header, functions + ordinal * 4, 4).unwrap_or(0);
        if function < directory || function >= directory + size {
            list.push(name);
        }
    }
    list
}

/// The checks of the loader on the base relocations.
pub fn relocations(file: &[u8], header: &Header) -> Result<(), &'static str> {
    const BAD: &str = "damaged PE file: the relocation table is broken";
    let mut at = 0;
    while header.relocations != 0 && at + 8 <= header.relocation_size {
        let page = read(file, header, header.relocations + at, 4).ok_or(BAD)?;
        let block = read(file, header, header.relocations + at + 4, 4).ok_or(BAD)?;
        if block < 8 || at + block > header.relocation_size {
            return Err(BAD);
        }
        for j in 0..(block - 8) / 2 {
            let entry = read(file, header, header.relocations + at + 8 + j * 2, 2).ok_or(BAD)?;
            match entry >> 12 {
                0 => {}
                10 => {
                    read(file, header, page + (entry & 0xFFF), 8).ok_or(BAD)?;
                }
                _ => return Err("unsupported relocation in the Windows program"),
            }
        }
        at += block;
    }
    Ok(())
}

/// The thread local storage of a program (the loader does not set up that of a DLL).
pub fn thread_storage(file: &[u8], header: &Header) -> Result<(), &'static str> {
    const BAD: &str = "damaged PE file: the thread local storage is broken or bigger than 1 MiB";
    if header.tls == 0 {
        return Ok(());
    }
    let field = |at: u64, n: u64| read(file, header, header.tls + at, n).ok_or(BAD);
    let (start, end, zero) = (field(0, 8)?, field(8, 8)?, field(32, 4)?);
    end.checked_sub(start).and_then(|n| n.checked_add(zero)).filter(|&n| n <= TLS_LIMIT).map(|_| ()).ok_or(BAD)
}
