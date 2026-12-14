//! Imports, exports and relocations read straight from a PE file. The file is hostile input: every loop is
//! bounded and every read checked.

use super::pecheck::{Header, TLS_LIMIT, bytes, number};

const DESCRIPTORS: u64 = 4096;
const NAMES: u64 = 65536;

/// The file offset of an address in the image.
fn offset(header: &Header, rva: u64) -> Option<u64> {
    if rva < header.headers {
        return Some(rva);
    }
    let s = header.sections.iter().find(|s| rva >= s.rva && rva - s.rva < s.copy)?;
    Some(s.raw + (rva - s.rva))
}

fn read(file: &[u8], header: &Header, rva: u64, n: u64) -> Option<u64> {
    number(file, offset(header, rva)?, n)
}

fn text(file: &[u8], header: &Header, rva: u64) -> Option<String> {
    let at = offset(header, rva)?;
    let mut text = Vec::new();
    for k in 0..256 {
        match bytes(file, at + k, 1)?[0] {
            0 => break,
            b => text.push(b),
        }
    }
    Some(String::from_utf8_lossy(&text).into_owned())
}

/// Every DLL the image imports from and the functions; `#n` is an import by ordinal.
pub fn imports(file: &[u8], header: &Header) -> Result<Vec<(String, Vec<String>)>, &'static str> {
    const BAD: &str = "damaged PE file: the import table is broken";
    let mut list = Vec::new();
    let mut total = 0;
    for i in 0..DESCRIPTORS {
        if header.imports == 0 {
            break;
        }
        let at = header.imports + i * 20;
        let field = |n: u64| read(file, header, at + n, 4).ok_or(BAD);
        let (lookup, name, table) = (field(0)?, field(12)?, field(16)?);
        if name == 0 && table == 0 {
            break;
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
            if total > NAMES {
                return Err(BAD);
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
    let (count, functions, names, ordinals) = (field(24).min(NAMES), field(28), field(32), field(36));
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
        let block = read(file, header, header.relocations + at + 4, 4).ok_or(BAD)?;
        if block < 8 || at + block > header.relocation_size {
            return Err(BAD);
        }
        for j in 0..(block - 8) / 2 {
            let entry = read(file, header, header.relocations + at + 8 + j * 2, 2).ok_or(BAD)?;
            if !matches!(entry >> 12, 0 | 10) {
                return Err("unsupported relocation in the Windows program");
            }
        }
        at += block;
    }
    Ok(())
}

pub fn thread_storage(file: &[u8], header: &Header) -> Result<(), &'static str> {
    const BAD: &str = "damaged PE file: the thread local storage is broken or bigger than 1 MiB";
    if header.tls == 0 {
        return Ok(());
    }
    let field = |at: u64, n: u64| read(file, header, header.tls + at, n).ok_or(BAD);
    let (start, end, zero) = (field(0, 8)?, field(8, 8)?, field(32, 4)?);
    end.checked_sub(start).and_then(|n| n.checked_add(zero)).filter(|&n| n <= TLS_LIMIT).map(|_| ()).ok_or(BAD)
}
