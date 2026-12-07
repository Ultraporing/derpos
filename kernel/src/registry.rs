//! Windows registry hive files (the "regf" format), read only: the SOFTWARE, SYSTEM and NTUSER.DAT files of
//! an installed Windows, or a key saved with `reg save`. A hive is a header followed by bins of cells; a key
//! ("nk") lists its subkeys and its values ("vk"), whose data lie in further cells.
//!
//! The file is untrusted: every offset is checked, and loops and recursion are bounded.

use alloc::string::String;
use alloc::vec::Vec;

const BINS: usize = 0x1000;

pub struct Hive<'a> {
    data: &'a [u8],
}

/// A value: name (empty for the key's default value), type (REG_SZ is 1, REG_DWORD 4, ...) and data.
pub struct Value {
    pub name: String,
    pub kind: u32,
    pub data: Vec<u8>,
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

impl<'a> Hive<'a> {
    pub fn new(data: &'a [u8]) -> Option<Hive<'a>> {
        (data.get(..4)? == b"regf" && data.len() >= BINS + 32).then_some(Hive { data })
    }

    pub fn root(&self) -> Option<u32> {
        u32_at(self.data, 0x24)
    }

    /// The content of a cell (after its size field) if the cell is in use.
    fn cell(&self, offset: u32) -> Option<&'a [u8]> {
        let at = BINS.checked_add(offset as usize)?;
        let size = u32_at(self.data, at)? as i32;
        if size >= 0 {
            return None; // free
        }
        let length = size.unsigned_abs() as usize;
        if length < 8 {
            return None;
        }
        self.data.get(at + 4..at.checked_add(length)?)
    }

    fn name(bytes: &[u8], compressed: bool) -> String {
        if compressed {
            bytes.iter().map(|&b| b as char).collect()
        } else {
            let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&units)
        }
    }

    pub fn key_name(&self, key: u32) -> Option<String> {
        let nk = self.cell(key)?;
        if nk.get(..2)? != b"nk" {
            return None;
        }
        let length = u16_at(nk, 0x48)? as usize;
        Some(Self::name(nk.get(0x4C..0x4C + length)?, u16_at(nk, 2)? & 0x20 != 0))
    }

    /// The offsets of the keys in a subkey list ("lf", "lh", "li" or an "ri" of such lists).
    fn list(&self, offset: u32, depth: u32, out: &mut Vec<u32>) -> Option<()> {
        let cell = self.cell(offset)?;
        let count = u16_at(cell, 2)? as usize;
        match cell.get(..2)? {
            b"lf" | b"lh" => {
                for i in 0..count {
                    out.push(u32_at(cell, 4 + i * 8)?);
                }
            }
            b"li" => {
                for i in 0..count {
                    out.push(u32_at(cell, 4 + i * 4)?);
                }
            }
            b"ri" if depth < 2 => {
                for i in 0..count {
                    self.list(u32_at(cell, 4 + i * 4)?, depth + 1, out)?;
                }
            }
            _ => return None,
        }
        (out.len() <= 65536).then_some(())
    }

    pub fn subkeys(&self, key: u32) -> Vec<(String, u32)> {
        let mut found = Vec::new();
        let _ = (|| -> Option<()> {
            let nk = self.cell(key)?;
            let count = u32_at(nk, 0x14)?;
            let list = u32_at(nk, 0x1C)?;
            if count == 0 || list == u32::MAX {
                return Some(());
            }
            let mut offsets = Vec::new();
            self.list(list, 0, &mut offsets)?;
            for offset in offsets {
                if let Some(name) = self.key_name(offset) {
                    found.push((name, offset));
                }
            }
            Some(())
        })();
        found
    }

    /// The data of a value: inline in the offset field (a size of at most 4 with the top bit set), in one cell,
    /// or in a "db" list of blocks.
    fn data(&self, vk: &[u8]) -> Option<Vec<u8>> {
        let raw = u32_at(vk, 4)?;
        let (length, inline) = ((raw & 0x7FFF_FFFF) as usize, raw & 0x8000_0000 != 0);
        let offset = u32_at(vk, 8)?;
        if inline {
            return Some(vk.get(8..8 + length.min(4))?.to_vec());
        }
        if length == 0 || offset == u32::MAX {
            return Some(Vec::new());
        }
        let cell = self.cell(offset)?;
        if cell.get(..2) == Some(b"db") && length > 16344 {
            let blocks = u16_at(cell, 2)? as usize;
            let list = self.cell(u32_at(cell, 4)?)?;
            let mut out = Vec::new();
            for i in 0..blocks {
                let block = self.cell(u32_at(list, i * 4)?)?;
                out.extend_from_slice(block.get(..(length - out.len()).min(16344).min(block.len()))?);
            }
            return Some(out);
        }
        Some(cell.get(..length)?.to_vec())
    }

    pub fn values(&self, key: u32) -> Vec<Value> {
        let mut found = Vec::new();
        let _ = (|| -> Option<()> {
            let nk = self.cell(key)?;
            let count = (u32_at(nk, 0x24)? as usize).min(65536);
            let list = u32_at(nk, 0x28)?;
            if count == 0 || list == u32::MAX {
                return Some(());
            }
            let list = self.cell(list)?;
            for i in 0..count {
                let Some(vk) = u32_at(list, i * 4).and_then(|o| self.cell(o)) else { continue };
                if vk.get(..2) != Some(b"vk") {
                    continue;
                }
                let length = u16_at(vk, 2)? as usize;
                let name = Self::name(vk.get(0x14..0x14 + length)?, u16_at(vk, 0x10)? & 1 != 0);
                if let (Some(kind), Some(data)) = (u32_at(vk, 0xC), self.data(vk)) {
                    found.push(Value { name, kind, data });
                }
            }
            Some(())
        })();
        found
    }

    /// The key at a path like `Software\Vendor\Product` (also with `/`), names compared without regard to case.
    pub fn find(&self, path: &str) -> Option<u32> {
        self.find_from(self.root()?, path)
    }

    /// The key at `path` below `start`.
    pub fn find_from(&self, start: u32, path: &str) -> Option<u32> {
        let mut key = start;
        for part in path.split(['\\', '/']).filter(|p| !p.is_empty()) {
            key = self.subkeys(key).into_iter().find(|(n, _)| n.eq_ignore_ascii_case(part))?.1;
        }
        Some(key)
    }
}

/// A value as text, like `reg query` shows it.
pub fn describe(kind: u32, data: &[u8]) -> String {
    let wide = |data: &[u8]| -> String {
        let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        String::from_utf16_lossy(&units[..end])
    };
    match kind {
        1 => alloc::format!("REG_SZ    {}", wide(data)),
        2 => alloc::format!("REG_EXPAND_SZ    {}", wide(data)),
        4 if data.len() >= 4 => {
            alloc::format!("REG_DWORD    {} (0x{:x})", u32_at(data, 0).unwrap_or(0), u32_at(data, 0).unwrap_or(0))
        }
        11 if data.len() >= 8 => {
            alloc::format!("REG_QWORD    {}", u64::from_le_bytes(data[..8].try_into().unwrap_or([0; 8])))
        }
        7 => {
            let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let text = String::from_utf16_lossy(&units);
            let parts: Vec<&str> = text.split('\0').filter(|p| !p.is_empty()).collect();
            alloc::format!("REG_MULTI_SZ    {}", parts.join(" | "))
        }
        3 => {
            let hex: String = data.iter().take(64).map(|b| alloc::format!("{b:02x}")).collect();
            alloc::format!("REG_BINARY    {hex}{}", if data.len() > 64 { "..." } else { "" })
        }
        _ => alloc::format!("type {kind}, {} bytes", data.len()),
    }
}
