//! The export table and the thread local storage of a PE32 image in memory (`image.rs`). The image is hostile: every
//! table is read with checks and counted against a limit. Nothing of the kernel may be used here (derptool's tests).

use super::*;

/// The most exports of one DLL, and the most bytes of `__declspec(thread)` data of one image.
const EXPORT_LIMIT: u64 = 65536;
const TLS_LIMIT: u64 = 1 << 20;
const CALLBACK_LIMIT: u64 = 16;
const EXPORTS: &str = "damaged PE file: the export table is broken";
const TLS: &str = "damaged PE file: the thread local storage is broken";

/// What all the DLLs of a program may have together: exports, and bytes of export, forwarder and import names.
const EXPORT_BUDGET: usize = 1 << 18;
const NAME_BUDGET: usize = 16 << 20;
const TOO_MUCH: &str = "the DLLs of the program have too many exports or too long names";

/// What is left of it.
pub struct Budget {
    pub exports: usize,
    pub names: usize,
}

impl Default for Budget {
    fn default() -> Budget {
        Budget { exports: EXPORT_BUDGET, names: NAME_BUDGET }
    }
}

impl Budget {
    pub(super) fn name(&mut self, length: usize) -> Result<(), &'static str> {
        self.names = self.names.checked_sub(length).ok_or(TOO_MUCH)?;
        Ok(())
    }

    /// Room for one more export in `found`.
    fn push(&mut self, found: &mut Vec<Export>, name: String, target: Target) -> Result<(), &'static str> {
        self.exports = self.exports.checked_sub(1).ok_or(TOO_MUCH)?;
        found.try_reserve(1).map_err(|_| MEMORY)?;
        found.push(Export { name, target });
        Ok(())
    }
}

/// Where an exported function is.
#[derive(Clone)]
pub enum Target {
    /// At this place of the image.
    Rva(u32),
    /// In another DLL: `module.function` or `module.#number`.
    Forward(String),
}

/// An export by name, or by number (`#n`).
pub struct Export {
    pub name: String,
    pub target: Target,
}

/// The `__declspec(thread)` data of an image and the functions called before its entry point.
pub struct Tls {
    /// What a thread starts with: this data, then `zero` bytes of zeros.
    pub data: Vec<u8>,
    pub zero: u32,
    /// Where in the image the module's index is put.
    pub index_at: u32,
    /// Addresses in the program.
    pub callbacks: Vec<u32>,
}

/// The exports sorted by name. `directory` is the export directory: an address in it is a forwarder.
pub fn exports(data: &[u8], (rva, size): (u64, u64), budget: &mut Budget) -> Result<Vec<Export>, &'static str> {
    let mut found: Vec<Export> = Vec::new();
    if rva == 0 {
        return Ok(found);
    }
    let n = |at: u64| number(data, at, 4).ok_or(EXPORTS);
    let (base, total, count) = (n(rva + 16)?, n(rva + 20)?, n(rva + 24)?);
    let (functions, names, ordinals) = (n(rva + 28)?, n(rva + 32)?, n(rva + 36)?);
    // a hostile table may point at one long name again and again: every copy is counted
    let name_at = |at: u64, budget: &mut Budget| -> Result<String, &'static str> {
        let name = text(data, at).map_err(|e| if e == MEMORY { MEMORY } else { EXPORTS })?;
        budget.name(name.len())?;
        Ok(name)
    };
    let target = |index: u64, budget: &mut Budget| -> Result<Option<Target>, &'static str> {
        Ok(match n(functions + index * 4)? {
            0 => None,
            at if at >= rva && at < rva.saturating_add(size) => Some(Target::Forward(name_at(at, budget)?)),
            at if at < data.len() as u64 => Some(Target::Rva(at as u32)),
            _ => return Err(EXPORTS),
        })
    };
    for i in 0..total.min(EXPORT_LIMIT) {
        if let Some(target) = target(i, budget)? {
            let name = numbered(base.wrapping_add(i) & 0xFFFF)?;
            budget.push(&mut found, name, target)?;
        }
    }
    for i in 0..count.min(EXPORT_LIMIT) {
        let name = name_at(n(names + i * 4)?, budget)?;
        let index = number(data, ordinals + i * 2, 2).ok_or(EXPORTS)?;
        if let Some(target) = target(index, budget)? {
            budget.push(&mut found, name, target)?;
        }
    }
    found.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}

/// The TLS directory at `rva` of an image that lies at `base` (its addresses are relocated already).
pub fn tls(data: &[u8], base: u32, rva: u64) -> Result<Option<Tls>, &'static str> {
    if rva == 0 {
        return Ok(None);
    }
    let n = |at: u64| number(data, at, 4).ok_or(TLS);
    let inside = |address: u64| address.checked_sub(base as u64).filter(|&a| a <= data.len() as u64).ok_or(TLS);
    let (start, end) = (inside(n(rva)?)?, inside(n(rva + 4)?)?);
    let index_at = inside(n(rva + 8)?)?;
    let (callbacks_at, zero) = (n(rva + 12)?, n(rva + 16)?);
    if end < start || end - start + zero > TLS_LIMIT || index_at + 4 > data.len() as u64 {
        return Err(TLS);
    }
    let mut callbacks = Vec::new();
    if callbacks_at != 0 {
        let list = inside(callbacks_at)?;
        for i in 0..=CALLBACK_LIMIT {
            let function = n(list + i * 4)?;
            if function == 0 {
                break;
            }
            if i == CALLBACK_LIMIT || inside(function)? >= data.len() as u64 {
                return Err(TLS);
            }
            callbacks.push(function as u32);
        }
    }
    let data = copy(&data[start as usize..end as usize])?;
    Ok(Some(Tls { data, zero: zero as u32, index_at: index_at as u32, callbacks }))
}
