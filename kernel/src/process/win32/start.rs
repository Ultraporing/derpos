//! The code of its own that a 32 bit program runs around its calls: the `DllMain` and TLS callback calls that the
//! kernel lists (`notify.rs`), the first instructions of a new thread, and the `__declspec(thread)` data of each
//! thread.

use super::image::{Image, Tls};
use super::stubs::*;
use super::table;
use super::*;

/// The first thread's array of the modules' thread local storage, its blocks behind it, in the pages below the stubs.
pub(super) const TLS_AREA: u64 = 0x3E00_0000;
const TLS_ROOM: u64 = 4 << 20;
/// The most modules with thread local storage.
const TLS_MODULES: usize = 64;
/// The functions that load and free DLLs, with their number of arguments.
const LOADING: &[(&str, u8)] =
    &[("LoadLibraryA", 1), ("LoadLibraryW", 1), ("LoadLibraryExA", 3), ("LoadLibraryExW", 3), ("FreeLibrary", 1)];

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

    fn call_at(&mut self, target: u32) {
        let next = self.here() + 5;
        self.number(&[0xE8], target.wrapping_sub(next));
    }

    /// The handler of `drive`'s registration at `fs:[0]`: an unwind that passes it leaves the call that was running,
    /// so the kernel is told (`number`) to drop the list.
    fn unwound(&mut self, number: u32) -> u32 {
        let handler = self.here();
        // mov eax, [esp+4]; test dword [eax+4], EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND; jz over the call
        self.put(&[0x8B, 0x44, 0x24, 0x04, 0xF7, 0x40, 0x04, 0x06, 0, 0, 0, 0x74, 0x07]);
        self.system(number);
        self.number(&[0xB8], 1); // continue search
        self.put(&[0xC3]);
        handler
    }

    /// The function that makes the calls of the list the kernel was just told to make, and returns its result in EAX.
    /// `dropped` is the number that drops the list.
    fn drive(&mut self, dropped: u32) -> u32 {
        let handler = self.unwound(dropped);
        let drive = self.here();
        self.put(&[0x53]); // push ebx
        self.number(&[0x68], handler);
        self.put(&[0x64, 0xFF, 0x35, 0, 0, 0, 0]); // push dword fs:[0]
        self.put(&[0x64, 0x89, 0x25, 0, 0, 0, 0]); // mov fs:[0], esp
        self.put(&[0x83, 0xEC, 0x14, 0x89, 0xE3]); // sub esp, 20; mov ebx, esp
        let top = self.here();
        self.system(NEXT_CALL);
        self.put(&[0x85, 0xC0]); // test eax, eax
        let done = self.forward(&[0x0F, 0x84]);
        // the kernel wrote the function and its four arguments: pop eax; call eax; mov esp, ebx; mov [esp], eax
        self.put(&[0x58, 0xFF, 0xD0, 0x89, 0xDC, 0x89, 0x04, 0x24]);
        self.jump(top);
        self.land(done);
        self.put(&[0x8B, 0x44, 0x24, 0x04, 0x83, 0xC4, 0x14]); // mov eax, [esp+4]; add esp, 20
        self.put(&[0x64, 0x8F, 0x05, 0, 0, 0, 0, 0x83, 0xC4, 0x04, 0x5B, 0xC3]); // pop fs:[0]; add esp, 4; pop ebx; ret
        drive
    }

    /// Under the loader lock: the kernel makes a list (`number`), whose calls are made. EAX is its result.
    fn listed(&mut self, number: u32, drive: u32) {
        self.system(LOADER_LOCK);
        self.system(number);
        self.call_at(drive);
        self.put(&[0x50]); // push eax
        self.system(LOADER_UNLOCK);
        self.put(&[0x58]); // pop eax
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
        let Some(number) = table::number(name) else { return };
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

/// Appends to the stubs what runs around the program: the start before `entry`, the ways a thread starts, a thread
/// ends and the process ends, and what loads and frees DLLs.
pub(super) fn code(stubs: &mut Vec<u8>) -> Entries {
    let mut c = Code(stubs);
    // the calls of the lists made under the loader lock, and those of window procedures
    let drive = c.drive(DROP_LOCKED_CALLS);
    let drive_free = c.drive(DROP_CALLS);

    // ExitProcess(code): the first thread to ask makes the detach calls, then the kernel
    let exit_process = c.here();
    c.put(&[0x8B, 0x74, 0x24, 0x04]); // mov esi, [esp+4]
    c.system(EXIT_CLAIM);
    c.put(&[0x85, 0xC0]); // test eax, eax
    let again = c.forward(&[0x0F, 0x84]);
    c.call_at(drive);
    c.land(again);
    c.put(&[0x56, 0x6A, 0x00]); // push esi; push 0
    c.system(0); // ExitProcess

    // ExitThread(code): the last thread ends the process; else the detach calls, then the kernel
    let exit_thread = c.here();
    c.put(&[0x8B, 0x74, 0x24, 0x04]); // mov esi, [esp+4]
    c.system(THREAD_LEAVES);
    c.put(&[0x83, 0xF8, 0x01, 0x0F, 0x84]); // cmp eax, 1; je exit_process
    let next = c.here() + 4;
    c.put(&exit_process.wrapping_sub(next).to_le_bytes());
    c.put(&[0x83, 0xF8, 0x02]); // cmp eax, 2
    let leaving = c.forward(&[0x0F, 0x84]);
    c.listed(BEGIN_DETACH, drive);
    c.land(leaving);
    c.put(&[0x56, 0x6A, 0x00]);
    c.system(THREAD_END);

    // a new thread (RtlUserThreadStart: its function in EAX, the parameter in EBX): the attach calls, the function, and
    // the end with what that returns
    let thread = c.here();
    c.put(&[0x53, 0x50]); // push ebx; push eax
    c.listed(BEGIN_ATTACH, drive);
    c.put(&[0x58, 0xFF, 0xD0, 0x50, 0x6A, 0x00]); // pop eax; call eax; push eax; push 0
    c.jump(exit_thread);

    // the first thread: the entry point in EAX, the process block in EBX
    let main = c.here();
    c.put(&[0x50]); // push eax
    c.listed(BEGIN_START, drive);
    c.put(&[0x58, 0xFF, 0xE0]); // pop eax; jmp eax

    // the stack is as the caller left it when the kernel reads the arguments
    for &(name, arguments) in LOADING {
        let Some(number) = table::number(name) else { continue };
        let at = c.here();
        c.listed(number as u32, drive);
        c.put(&[0xC2, arguments * 4, 0]); // ret n
        c.patch(name, &[], at);
    }
    // the functions that call window procedures: the kernel lists the calls, no lock is held while they run
    for (number, function) in table::functions().enumerate().filter(|f| f.1.calls_back) {
        let at = c.here();
        c.system(number as u32);
        c.call_at(drive_free);
        c.put(&[0xC2, function.arguments * 4, 0]); // ret n
        c.patch(function.name, &[], at);
    }
    // GetProcAddress takes the loader lock only if the kernel says (-1) that a forwarder has to be followed
    if let Some(number) = table::number("GetProcAddress") {
        let at = c.here();
        c.system(number as u32);
        c.put(&[0x83, 0xF8, 0xFF]); // cmp eax, -1
        let done = c.forward(&[0x0F, 0x85]);
        c.listed(PROC_LOCKED, drive);
        c.land(done);
        c.put(&[0xC2, 0x08, 0x00]); // ret 8
        c.patch("GetProcAddress", &[], at);
    }
    // (module, code): the DLL goes, then the thread ends as with ExitThread(code)
    if let Some(number) = table::number("FreeLibraryAndExitThread") {
        let at = c.here();
        c.listed(number as u32, drive);
        c.put(&[0x8B, 0x44, 0x24, 0x08, 0x50, 0x6A, 0x00]); // mov eax, [esp+8]; push eax; push 0
        c.jump(exit_thread);
        c.patch("FreeLibraryAndExitThread", &[], at);
    }

    // what the entry point returns to ends the process with EAX
    let next = STUBS as u32 + 8;
    c.0[..4].copy_from_slice(&[0x50, 0x6A, 0x00, 0xE9]); // push eax; push 0; jmp
    c.0[4..8].copy_from_slice(&exit_process.wrapping_sub(next).to_le_bytes());
    c.patch("ExitProcess", &[], exit_process);
    c.patch("ExitThread", &[], exit_thread);
    Entries { main, thread }
}

/// Takes a place among the `__declspec(thread)` data for an image that has any, and writes its number into the image,
/// which must not be in the program's memory yet.
pub(super) fn tls_template(
    templates: &mut Vec<Option<Vec<u8>>>,
    image: &mut Image,
) -> Result<Option<usize>, &'static str> {
    const BROKEN: &str = "the thread local storage of the program is too big";
    let Some(Tls { data, zero, index_at, .. }) = &image.tls else { return Ok(None) };
    let length = data.len() as u64 + *zero as u64;
    let slot = templates.iter().position(Option::is_none).unwrap_or(templates.len());
    if slot >= TLS_MODULES || tls_room(templates) + length.max(1).next_multiple_of(16) > TLS_ROOM {
        return Err(BROKEN);
    }
    let mut block = data.clone();
    block.resize(length as usize, 0);
    let index_at = *index_at as usize;
    image.data[index_at..index_at + 4].copy_from_slice(&(slot as u32).to_le_bytes());
    if slot == templates.len() {
        templates.push(Some(block));
    } else {
        templates[slot] = Some(block);
    }
    Ok(Some(slot))
}

/// The room the array and the blocks of one thread take.
pub(super) fn tls_room(templates: &[Option<Vec<u8>>]) -> u64 {
    let blocks: u64 = templates.iter().flatten().map(|t| (t.len() as u64).max(1).next_multiple_of(16)).sum();
    (TLS_MODULES * 4) as u64 + blocks
}

impl Process {
    /// Puts a thread's array and blocks at `at`, in memory the loader may map (`at` and the result are addresses of
    /// the program); returns the array's address.
    pub(super) fn place_tls(&mut self, templates: &[Option<Vec<u8>>], at: u64) -> Result<u32, &'static str> {
        self.copy_in(BASE + at, &[0; TLS_MODULES * 4], true, false)?;
        let mut block_at = at + (TLS_MODULES * 4) as u64;
        for (index, block) in templates.iter().enumerate() {
            let Some(block) = block else { continue };
            self.copy_in(BASE + block_at, block, true, false)?;
            self.copy_in(BASE + at + index as u64 * 4, &(block_at as u32).to_le_bytes(), true, false)?;
            block_at += (block.len() as u64).max(1).next_multiple_of(16);
        }
        Ok(at as u32)
    }
}
