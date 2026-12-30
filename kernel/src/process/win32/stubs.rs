//! The stubs of a 32 bit program: the code its imports of DerpOS's functions point to.

use super::dlls::is_kernel;
use super::table;
use super::*;
use alloc::collections::BTreeMap;

/// The calls of the program's own code (`start.rs`): a thread ends, a new thread waits while it is suspended, the
/// loader lock, a thread is about to end, the process is about to end.
pub(super) const THREAD_END: u32 = u32::MAX;
pub(super) const THREAD_GATE: u32 = u32::MAX - 1;
pub(super) const LOADER_LOCK: u32 = u32::MAX - 2;
pub(super) const LOADER_UNLOCK: u32 = u32::MAX - 3;
pub(super) const THREAD_LEAVES: u32 = u32::MAX - 4;
pub(super) const EXIT_CLAIM: u32 = u32::MAX - 5;
/// The next `DllMain` or TLS callback call, and the lists of them (`notify.rs`).
pub(super) const NEXT_CALL: u32 = u32::MAX - 6;
pub(super) const BEGIN_START: u32 = u32::MAX - 7;
pub(super) const BEGIN_ATTACH: u32 = u32::MAX - 8;
pub(super) const BEGIN_DETACH: u32 = u32::MAX - 9;
/// `GetProcAddress` under the loader lock.
pub(super) const PROC_LOCKED: u32 = u32::MAX - 10;
/// An exception unwinds past a list's calls: the list goes, without or with the loader lock it was made under.
pub(super) const DROP_CALLS: u32 = u32::MAX - 11;
pub(super) const DROP_LOCKED_CALLS: u32 = u32::MAX - 12;
/// The number of the first stub of a function that is missing.
pub(super) const MISSING: u32 = 0x1_0000;
/// Different functions that are not there, over the program and all its DLLs.
const MISSING_LIMIT: usize = 8192;
/// The bytes of their names, all together.
const MISSING_BYTES: usize = 1 << 20;

/// `mov eax, number; int 0x80; ret n`: the callee removes the arguments (stdcall).
fn code(number: u32, arguments: u8) -> [u8; STUB] {
    let mut code = [0xCC; STUB];
    code[0] = 0xB8;
    code[1..5].copy_from_slice(&number.to_le_bytes());
    code[5..7].copy_from_slice(&[0xCD, 0x80]);
    code[7..10].copy_from_slice(&[0xC2, arguments * 4, 0]);
    code
}

/// The stubs: first what the entry point returns to, then one of each function of `FUNCTIONS`, then those that are
/// missing.
#[derive(Default)]
pub(super) struct Stubs {
    pub code: Vec<u8>,
    /// The names of the missing ones by their number.
    pub names: Vec<String>,
    by_name: BTreeMap<String, u32>,
    bytes: usize,
}

impl Stubs {
    pub(super) fn new() -> Stubs {
        // room for what the entry point returns to (`start::code`)
        let mut bytes = alloc::vec![0xCC; STUB];
        for (number, function) in table::functions().enumerate() {
            bytes.extend_from_slice(&code(number as u32, function.arguments));
        }
        Stubs { code: bytes, names: Vec::new(), by_name: BTreeMap::new(), bytes: 0 }
    }

    /// The stub of a function of KERNEL32, USER32 or GDI32, if it is provided.
    pub(super) fn function(stem: &str, name: &str) -> Option<u32> {
        let number = table::find(if is_kernel(stem) { "kernel32" } else { stem }, name)?;
        Some(STUBS as u32 + ((number + 1) * STUB) as u32)
    }

    /// A stub that ends the program with the name of the function it calls.
    pub(super) fn missing(&mut self, stem: &str, name: &str) -> Result<u32, &'static str> {
        // the functions of the system are named alone, those of a DLL file with it
        let full = match is_kernel(stem) || matches!(stem, "user32" | "ntdll") {
            true => String::from(name),
            false => alloc::format!("{stem}.{name}"),
        };
        if let Some(&address) = self.by_name.get(&full) {
            return Ok(address);
        }
        if self.names.len() >= MISSING_LIMIT || self.bytes + full.len() > MISSING_BYTES {
            return Err("too many functions that are not implemented");
        }
        let address = STUBS as u32 + self.code.len() as u32;
        self.code.extend_from_slice(&code(MISSING + self.names.len() as u32, 0));
        self.bytes += full.len();
        self.names.push(full.clone());
        self.by_name.insert(full, address);
        Ok(address)
    }
}
