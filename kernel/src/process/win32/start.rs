//! The code of its own that a 32 bit program runs around its calls: `DllMain` and the TLS callbacks when the program
//! and its threads start and end, the first instructions of a new thread, and the `__declspec(thread)` data of each
//! thread.

use super::image::{Image, Tls};
use super::stubs::{EXIT_CLAIM, LOADER_LOCK, LOADER_UNLOCK, THREAD_END, THREAD_GATE, THREAD_LEAVES};
use super::table::FUNCTIONS;
use super::*;

/// The first thread's array of the modules' thread local storage, its blocks behind it, in the pages below the stubs.
pub(super) const TLS_AREA: u64 = 0x3E00_0000;
const TLS_ROOM: u64 = 4 << 20;
/// The most modules with thread local storage.
const TLS_MODULES: usize = 64;
/// STATUS_DLL_INIT_FAILED
const INIT_FAILED: u32 = 0xC000_0142;
/// The `DllMain` reasons.
const PROCESS_DETACH: u8 = 0;
const PROCESS_ATTACH: u8 = 1;
const THREAD_ATTACH: u8 = 2;
const THREAD_DETACH: u8 = 3;

/// A function to call for a module, as `DllMain(module, reason, reserved)`.
pub(super) struct Call {
    function: u32,
    module: u32,
    /// A `DllMain`, by the module's place among the DLLs: its failure at the start ends the program, and
    /// `DisableThreadLibraryCalls` keeps it from hearing of threads.
    main: Option<u32>,
}

/// The calls of one image: its TLS callbacks and then its entry point, if it is the DLL number `dll`.
pub(super) fn calls_of(image: &Image, dll: Option<usize>, calls: &mut Vec<Call>) {
    let callbacks = image.tls.iter().flat_map(|t| &t.callbacks);
    calls.extend(callbacks.map(|&function| Call { function, module: image.base, main: None }));
    if let Some(index) = dll
        && image.entry != 0
    {
        calls.push(Call { function: image.entry, module: image.base, main: Some(index as u32) });
    }
}

/// The code being made; it lies at `STUBS`.
struct Code<'a>(&'a mut Vec<u8>);

impl Code<'_> {
    fn here(&self) -> u32 {
        STUBS as u32 + self.0.len() as u32
    }

    fn put(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    fn number(&mut self, opcode: &[u8], value: u32) {
        self.put(opcode);
        self.put(&value.to_le_bytes());
    }

    fn jump(&mut self, target: u32) {
        let next = self.here() + 5;
        self.number(&[0xE9], target.wrapping_sub(next));
    }

    /// `int 0x80` with the number in EAX.
    fn system(&mut self, number: u32) {
        self.number(&[0xB8], number);
        self.put(&[0xCD, 0x80]);
    }

    /// One call; EBX holds the stack pointer, which is put back.
    fn call(&mut self, call: &Call, reason: u8, reserved: u8) {
        let threads = matches!(reason, THREAD_ATTACH | THREAD_DETACH);
        if let Some(index) = call.main.filter(|_| threads) {
            self.number(&[0x80, 0x3D], NOTIFY as u32 + QUIET + index); // cmp byte [quiet], 0
            self.put(&[0x00, 0x75, 18]); // jne over the 18 bytes of the call
        }
        self.put(&[0x6A, reserved, 0x6A, reason]);
        self.number(&[0x68], call.module);
        self.number(&[0xB8], call.function);
        self.put(&[0xFF, 0xD0, 0x89, 0xDC]); // call eax; mov esp, ebx
    }

    /// A conditional jump forward; `land` sets where to.
    fn forward(&mut self, opcode: &[u8]) -> usize {
        self.number(opcode, 0);
        self.0.len()
    }

    fn land(&mut self, from: usize) {
        let distance = (self.0.len() - from) as u32;
        self.0[from - 4..from].copy_from_slice(&distance.to_le_bytes());
    }

    /// A stub that jumps to `target` instead of calling the kernel.
    fn patch(&mut self, name: &str, prefix: &[u8], target: u32) {
        let Some(number) = FUNCTIONS.iter().position(|f| f.name == name) else { return };
        let at = (number + 1) * STUB;
        let next = STUBS as u32 + (at + prefix.len() + 5) as u32;
        let jump = target.wrapping_sub(next).to_le_bytes();
        self.0[at..at + prefix.len()].copy_from_slice(prefix);
        self.0[at + prefix.len()] = 0xE9;
        self.0[at + prefix.len() + 1..at + prefix.len() + 5].copy_from_slice(&jump);
    }
}

/// The places in the code the kernel needs.
pub(super) struct Entries {
    /// Where the first thread starts.
    pub main: u32,
    /// Where another thread starts, with its function and parameter on the stack.
    pub thread: u32,
}

/// Appends to the stubs what runs around the program: the attach calls before `entry`, and the ways a thread starts,
/// a thread ends and the process ends. `calls` are in the order of attaching.
pub(super) fn code(stubs: &mut Vec<u8>, calls: &[Call], entry: u32) -> Entries {
    let mut c = Code(stubs);

    // ExitProcess(code): the first thread to ask makes the detach calls, then the kernel
    let exit_process = c.here();
    c.put(&[0x8B, 0x74, 0x24, 0x04]); // mov esi, [esp+4]
    c.system(EXIT_CLAIM);
    c.put(&[0x85, 0xC0]); // test eax, eax
    let again = c.forward(&[0x0F, 0x84]);
    c.put(&[0x89, 0xE3]); // mov ebx, esp
    for call in calls.iter().rev() {
        c.call(call, PROCESS_DETACH, 1);
    }
    c.land(again);
    c.put(&[0x56, 0x6A, 0x00]); // push esi; push 0
    c.system(0); // ExitProcess

    // ExitThread(code): the last thread ends the process; else the detach calls, then the kernel
    let exit_thread = c.here();
    c.put(&[0x8B, 0x74, 0x24, 0x04, 0x89, 0xE3]); // mov esi, [esp+4]; mov ebx, esp
    c.system(THREAD_LEAVES);
    c.put(&[0x83, 0xF8, 0x01, 0x0F, 0x84]); // cmp eax, 1; je exit_process
    let next = c.here() + 4;
    c.put(&exit_process.wrapping_sub(next).to_le_bytes());
    c.put(&[0x83, 0xF8, 0x02]); // cmp eax, 2
    let leaving = c.forward(&[0x0F, 0x84]);
    c.system(LOADER_LOCK);
    for call in calls.iter().rev() {
        c.call(call, THREAD_DETACH, 0);
    }
    c.system(LOADER_UNLOCK);
    c.land(leaving);
    c.put(&[0x56, 0x6A, 0x00]);
    c.system(THREAD_END);

    // a new thread: wait while suspended, the attach calls, its function, and the end with what that returns
    let thread = c.here();
    c.system(THREAD_GATE);
    c.put(&[0x89, 0xE3]); // mov ebx, esp
    c.system(LOADER_LOCK);
    for call in calls {
        c.call(call, THREAD_ATTACH, 0);
    }
    c.system(LOADER_UNLOCK);
    c.put(&[0x58, 0xFF, 0xD0, 0x50, 0x6A, 0x00]); // pop eax; call eax; push eax; push 0
    c.jump(exit_thread);

    let mut main = entry;
    if !calls.is_empty() {
        main = c.here();
        c.put(&[0x89, 0xE3]); // mov ebx, esp
        c.system(LOADER_LOCK);
        for call in calls {
            c.call(call, PROCESS_ATTACH, 0);
            if call.main.is_some() {
                // test eax, eax; jnz over; the program ends without another word
                c.put(&[0x85, 0xC0, 0x75, 14]);
                c.number(&[0x68], INIT_FAILED);
                c.put(&[0x6A, 0x00]);
                c.system(0);
            }
        }
        c.system(LOADER_UNLOCK);
        c.number(&[0xB8], entry);
        c.put(&[0xFF, 0xE0]); // jmp eax
    }

    // what the entry point returns to ends the process with EAX
    let next = STUBS as u32 + 8;
    c.0[..4].copy_from_slice(&[0x50, 0x6A, 0x00, 0xE9]); // push eax; push 0; jmp
    c.0[4..8].copy_from_slice(&exit_process.wrapping_sub(next).to_le_bytes());
    c.patch("ExitProcess", &[], exit_process);
    c.patch("ExitThread", &[], exit_thread);
    // (module, code): mov eax, [esp+8]; push eax; push 0
    c.patch("FreeLibraryAndExitThread", &[0x8B, 0x44, 0x24, 0x08, 0x50, 0x6A, 0x00], exit_thread);
    Entries { main, thread }
}

/// The `__declspec(thread)` data of the images that have any, as each thread gets it, and its index written into the
/// image. The images must not be in the program's memory yet.
pub(super) fn tls_templates(images: &mut [&mut Image]) -> Result<Vec<Vec<u8>>, &'static str> {
    const BROKEN: &str = "the thread local storage of the program is too big";
    let mut templates = Vec::new();
    let mut total = (TLS_MODULES * 4) as u64;
    for image in images.iter_mut() {
        let Some(Tls { data, zero, index_at, .. }) = &image.tls else { continue };
        let length = data.len() as u64 + *zero as u64;
        total += length.max(1).next_multiple_of(16);
        if templates.len() >= TLS_MODULES || total > TLS_ROOM {
            return Err(BROKEN);
        }
        let mut block = data.clone();
        block.resize(length as usize, 0);
        let index_at = *index_at as usize;
        image.data[index_at..index_at + 4].copy_from_slice(&(templates.len() as u32).to_le_bytes());
        templates.push(block);
    }
    Ok(templates)
}

/// The room the array and the blocks of one thread take.
pub(super) fn tls_room(templates: &[Vec<u8>]) -> u64 {
    let blocks: u64 = templates.iter().map(|t| (t.len() as u64).max(1).next_multiple_of(16)).sum();
    (TLS_MODULES * 4) as u64 + blocks
}

impl Process {
    /// Puts a thread's array and blocks at `at`, in mapped writable memory (`at` and the result are addresses of the
    /// program); returns the array's address, 0 if there is none.
    pub(super) fn place_tls(&mut self, templates: &[Vec<u8>], at: u64) -> Result<u32, &'static str> {
        let mut block_at = at + (TLS_MODULES * 4) as u64;
        for (index, block) in templates.iter().enumerate() {
            self.copy_in(BASE + block_at, block, true, false)?;
            self.copy_in(BASE + at + index as u64 * 4, &(block_at as u32).to_le_bytes(), true, false)?;
            block_at += (block.len() as u64).max(1).next_multiple_of(16);
        }
        Ok(if templates.is_empty() { 0 } else { at as u32 })
    }
}
