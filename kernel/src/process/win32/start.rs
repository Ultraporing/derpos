//! What runs before the entry point of a 32 bit program: the `__declspec(thread)` data of the program and its DLLs
//! is set up, and code of the program's own calls their TLS callbacks and `DllMain`.

use super::image::{Image, Tls};
use super::*;

/// The array of the modules' thread local storage, its blocks behind it, in the pages below the stubs.
const TLS_AREA: u64 = 0x3E00_0000;
const TLS_ROOM: u64 = 4 << 20;
/// The most modules with thread local storage.
const TLS_MODULES: usize = 64;
/// STATUS_DLL_INIT_FAILED
const INIT_FAILED: u32 = 0xC000_0142;

/// A function to call before the entry point, as `DllMain(module, DLL_PROCESS_ATTACH, 0)`.
pub(super) struct Call {
    function: u32,
    module: u32,
    /// A `DllMain`: its failure ends the program.
    main: bool,
}

/// The calls of one image: its TLS callbacks and then its entry point (`main`), if it is a DLL.
pub(super) fn calls_of(image: &Image, dll: bool, calls: &mut Vec<Call>) {
    let callbacks = image.tls.iter().flat_map(|t| &t.callbacks);
    calls.extend(callbacks.map(|&function| Call { function, module: image.base, main: false }));
    if dll && image.entry != 0 {
        calls.push(Call { function: image.entry, module: image.base, main: true });
    }
}

/// The code at `at` that makes the calls and goes on at `entry`; the stack is left as it was.
pub(super) fn code(at: u32, calls: &[Call], entry: u32) -> Vec<u8> {
    let mut code = alloc::vec![0x89, 0xE3]; // mov ebx, esp
    for call in calls {
        code.extend_from_slice(&[0x6A, 0x00, 0x6A, 0x01, 0x68]);
        code.extend_from_slice(&call.module.to_le_bytes());
        code.push(0xB8);
        code.extend_from_slice(&call.function.to_le_bytes());
        code.extend_from_slice(&[0xFF, 0xD0, 0x89, 0xDC]); // call eax; mov esp, ebx
        if call.main {
            // test eax, eax; jnz over; mov eax, failed; jmp to the stub the entry point returns to
            code.extend_from_slice(&[0x85, 0xC0, 0x75, 0x0A, 0xB8]);
            code.extend_from_slice(&INIT_FAILED.to_le_bytes());
            code.push(0xE9);
            let next = at + code.len() as u32 + 4;
            code.extend_from_slice(&(STUBS as u32).wrapping_sub(next).to_le_bytes());
        }
    }
    code.push(0xB8);
    code.extend_from_slice(&entry.to_le_bytes());
    code.extend_from_slice(&[0xFF, 0xE0]); // jmp eax
    code
}

impl Process {
    /// Gives every image with `__declspec(thread)` data its index and the thread its block of it; returns the address
    /// of the array, 0 if there is none. The images must not be in the program's memory yet.
    pub(super) fn load_tls(&mut self, images: &mut [&mut Image]) -> Result<u32, &'static str> {
        const BROKEN: &str = "the thread local storage of the program is too big";
        let mut at = TLS_AREA + (TLS_MODULES * 4) as u64;
        let mut index = 0usize;
        for image in images.iter_mut() {
            let Some(Tls { data, zero, index_at, .. }) = &image.tls else { continue };
            let length = data.len() as u64 + *zero as u64;
            if index >= TLS_MODULES || at + length > TLS_AREA + TLS_ROOM {
                return Err(BROKEN);
            }
            let mut block = data.clone();
            block.resize(length as usize, 0);
            let mut page = (BASE + at) & !(PAGE - 1);
            while page < BASE + at + length.max(1) {
                self.map(page, true, false)?;
                page += PAGE;
            }
            self.copy_in(BASE + at, &block, true, false)?;
            self.copy_in(BASE + TLS_AREA + index as u64 * 4, &(at as u32).to_le_bytes(), true, false)?;
            let index_at = *index_at as usize;
            image.data[index_at..index_at + 4].copy_from_slice(&(index as u32).to_le_bytes());
            index += 1;
            at = (at + length.max(1)).next_multiple_of(16);
        }
        Ok(if index == 0 { 0 } else { TLS_AREA as u32 })
    }
}
