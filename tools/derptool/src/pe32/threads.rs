//! Test programs for the threads of 32 bit programs: the objects they wait for, their thread local storage, and what a
//! DLL hears of them.

use super::{BASE, Program};

const THREADS: u32 = 4;
const ROUNDS: u32 = 100;
const INFINITE: u32 = u32::MAX;
const DLL: &str = "z32tdl.dll";

impl Program {
    /// `call` with numbers as arguments, given in the order of the function.
    fn with(&mut self, function: &str, arguments: &[u32]) {
        for &argument in arguments.iter().rev() {
            self.push(argument);
        }
        self.call(function);
    }

    /// The same, the first argument being what lies at `handle`.
    fn on(&mut self, function: &str, handle: u32, arguments: &[u32]) {
        for &argument in arguments.iter().rev() {
            self.push(argument);
        }
        self.address(&[0xFF, 0x35], handle); // push dword [handle]
        self.call(function);
    }

    /// `mov [at], eax`
    fn keep(&mut self, at: u32) {
        self.address(&[0xA3], at);
    }

    /// Ends the program unless `[at]` is `value`.
    fn holds(&mut self, at: u32, value: u32) {
        self.address(&[0xA1], at);
        self.expect(value);
    }

    /// A jump whose target is set later with `land`.
    fn forward(&mut self, opcode: &[u8]) -> usize {
        self.put(opcode);
        self.put(&[0; 4]);
        self.code.len()
    }

    fn land(&mut self, from: usize) {
        let distance = (self.code.len() - from) as u32;
        self.code[from - 4..from].copy_from_slice(&distance.to_le_bytes());
    }

    /// CreateThread of the function at `start`, its handle kept at `handle`.
    fn thread(&mut self, start: u32, parameter: u32, flags: u32, handle: u32, id: u32) {
        self.address(&[0x68], id);
        self.push(flags);
        self.push(parameter);
        self.address(&[0x68], BASE + start);
        self.push(0);
        self.push(0);
        self.call("CreateThread");
        self.keep(handle);
        self.put(&[0x85, 0xC0, 0x0F, 0x94, 0xC0, 0x0F, 0xB6, 0xC0]); // eax = handle == 0
        self.expect(0);
    }
}

/// `Z32TDL.DLL`: counts by reason what `DllMain` and a TLS callback hear, has a `__declspec(thread)` value, and says
/// when the process ends.
pub fn thread_library() -> Vec<u8> {
    let mut p = Program::new(&[]);
    p.dll = true;
    let (main, callback_count, index) = (p.space(16), p.space(16), p.space(4));
    // DllMain(module, reason, reserved): counts[reason] += 1
    p.put(&[0x8B, 0x44, 0x24, 0x08]); // mov eax, [esp+8]
    p.address(&[0xFF, 0x04, 0x85], main); // inc dword [main + eax * 4]
    p.put(&[0x85, 0xC0]); // test eax, eax
    let attached = p.forward(&[0x0F, 0x85]);
    p.put(&[0x53]); // EBX belongs to the caller
    p.push(-11i32 as u32);
    p.call("GetStdHandle");
    p.put(&[0x89, 0xC3]);
    p.print("process detach ok\r\n");
    p.put(&[0x5B]);
    p.land(attached);
    p.number(&[0xB8], 1);
    p.put(&[0xC2, 0x0C, 0x00]);
    let callback = p.function();
    p.put(&[0x8B, 0x44, 0x24, 0x08]);
    p.address(&[0xFF, 0x04, 0x85], callback_count);
    p.put(&[0xC2, 0x0C, 0x00]);
    // eax = counts[argument], of DllMain and of the callback (cdecl)
    let mains = p.function();
    p.put(&[0x8B, 0x44, 0x24, 0x04]);
    p.address(&[0x8B, 0x04, 0x85], main);
    p.put(&[0xC3]);
    let callbacks = p.function();
    p.put(&[0x8B, 0x44, 0x24, 0x04]);
    p.address(&[0x8B, 0x04, 0x85], callback_count);
    p.put(&[0xC3]);
    // the address of this thread's value
    let value = p.function();
    p.number(&[0x64, 0xA1], 0x2C);
    p.address(&[0x8B, 0x0D], index);
    p.put(&[0x8B, 0x04, 0x88, 0xC3]); // mov eax, [eax+ecx*4]
    p.thread_data(callback, index);
    p.export_table(&[("mains", Ok(mains)), ("callbacks", Ok(callbacks)), ("value", Ok(value))]);
    p.file(false)
}

const EXTRA: &[(&str, &str)] = &[
    ("KERNEL32.dll", "CreateThread"),
    ("KERNEL32.dll", "ExitThread"),
    ("KERNEL32.dll", "GetExitCodeThread"),
    ("KERNEL32.dll", "ResumeThread"),
    ("KERNEL32.dll", "SwitchToThread"),
    ("KERNEL32.dll", "Sleep"),
    ("KERNEL32.dll", "WaitForSingleObject"),
    ("KERNEL32.dll", "WaitForMultipleObjects"),
    ("KERNEL32.dll", "CreateEventA"),
    ("KERNEL32.dll", "SetEvent"),
    ("KERNEL32.dll", "CreateSemaphoreA"),
    ("KERNEL32.dll", "ReleaseSemaphore"),
    ("KERNEL32.dll", "InitializeCriticalSection"),
    ("KERNEL32.dll", "EnterCriticalSection"),
    ("KERNEL32.dll", "LeaveCriticalSection"),
    ("KERNEL32.dll", "TlsAlloc"),
    ("KERNEL32.dll", "TlsSetValue"),
    ("KERNEL32.dll", "TlsGetValue"),
    ("KERNEL32.dll", "DisableThreadLibraryCalls"),
    (DLL, "mains"),
    (DLL, "callbacks"),
    (DLL, "value"),
];

/// Four threads under a critical section, a suspended one that ends by `ExitThread`, and one that still waits when the
/// program ends; returns 7.
pub fn threads() -> Vec<u8> {
    let mut p = Program::new(EXTRA);
    let section = p.space(24);
    let (counter, go, never, done, slot) = (p.space(4), p.space(4), p.space(4), p.space(4), p.space(4));
    let (handles, id, code, flag) = (p.space(THREADS as usize * 4), p.space(4), p.space(4), p.space(4));
    let (more, output) = (p.space(4), p.space(4));
    let begin = p.forward(&[0xE9]);

    // a worker(number): waits for the start, adds ROUNDS times under the section, keeps its own values
    let worker = p.function();
    p.put(&[0x8B, 0x7C, 0x24, 0x04]); // mov edi, [esp+4]
    p.on("WaitForSingleObject", go, &[INFINITE]);
    p.expect(0);
    p.on("TlsGetValue", slot, &[]);
    p.expect(0);
    p.put(&[0x8D, 0x47, 0x01, 0x50]); // push edi+1
    p.address(&[0xFF, 0x35], slot);
    p.call("TlsSetValue");
    p.call("value");
    p.put(&[0x83, 0x38, 0x05]); // cmp dword [eax], 5
    p.expect_equal();
    p.put(&[0x89, 0x38]); // mov [eax], edi
    p.number(&[0xBD], ROUNDS); // mov ebp, ROUNDS
    let again = p.code.len();
    p.address(&[0x68], section);
    p.call("EnterCriticalSection");
    p.address(&[0x8B, 0x35], counter); // mov esi, [counter]
    p.call("SwitchToThread");
    p.put(&[0x46]); // inc esi
    p.address(&[0x89, 0x35], counter);
    p.address(&[0x68], section);
    p.call("LeaveCriticalSection");
    p.put(&[0x4D, 0x0F, 0x85]); // dec ebp; jnz
    let back = (again as i64 - (p.code.len() + 4) as i64) as u32;
    p.put(&back.to_le_bytes());
    p.on("TlsGetValue", slot, &[]);
    p.put(&[0x8D, 0x4F, 0x01, 0x39, 0xC8]); // cmp eax, edi+1
    p.expect_equal();
    p.call("value");
    p.put(&[0x39, 0x38]); // cmp [eax], edi
    p.expect_equal();
    p.on("ReleaseSemaphore", done, &[1, 0]);
    p.expect(1);
    p.put(&[0x8D, 0x47, 0x64, 0xC2, 0x04, 0x00]); // return edi+100

    let suspended = p.function();
    p.address(&[0xC7, 0x05], flag);
    p.put(&1u32.to_le_bytes());
    p.with("ExitThread", &[55]);

    let forever = p.function();
    p.on("WaitForSingleObject", never, &[INFINITE]);
    p.put(&[0xC2, 0x04, 0x00]);

    p.land(begin);
    p.push(-11i32 as u32);
    p.call("GetStdHandle");
    p.put(&[0x89, 0xC3]); // mov ebx, eax
    p.keep(output);
    p.address(&[0x68], section);
    p.call("InitializeCriticalSection");
    for event in [go, never] {
        p.with("CreateEventA", &[0, 1, 0, 0]);
        p.keep(event);
    }
    p.with("CreateSemaphoreA", &[0, 0, THREADS, 0]);
    p.keep(done);
    p.call("TlsAlloc");
    p.keep(slot);
    p.push(7);
    p.address(&[0xFF, 0x35], slot);
    p.call("TlsSetValue");
    p.thread(forever, 0, 0, more, id);
    for i in 0..THREADS {
        p.thread(worker, i, 0, handles + i * 4, id);
    }
    p.on("SetEvent", go, &[]);
    p.expect(1);
    p.push(INFINITE);
    p.push(1);
    p.address(&[0x68], handles);
    p.push(THREADS);
    p.call("WaitForMultipleObjects");
    p.expect(0);
    p.holds(counter, THREADS * ROUNDS);
    for i in 0..THREADS {
        p.address(&[0x68], code);
        p.address(&[0xFF, 0x35], handles + i * 4);
        p.call("GetExitCodeThread");
        p.holds(code, 100 + i);
        p.on("WaitForSingleObject", done, &[0]);
        p.expect(0);
        p.on("CloseHandle", handles + i * 4, &[]);
        p.expect(1);
    }
    p.on("TlsGetValue", slot, &[]);
    p.expect(7);
    p.call("value");
    p.put(&[0x83, 0x38, 0x05]); // this thread's copy is untouched
    p.expect_equal();
    p.print("threads, waits and critical section ok\r\n");

    // a suspended thread runs only after ResumeThread, and ends by ExitThread
    p.thread(suspended, 0, 4, more, id);
    p.with("Sleep", &[50]);
    p.holds(flag, 0);
    p.on("ResumeThread", more, &[]);
    p.expect(1);
    p.on("WaitForSingleObject", more, &[INFINITE]);
    p.expect(0);
    p.holds(flag, 1);
    p.address(&[0x68], code);
    p.address(&[0xFF, 0x35], more);
    p.call("GetExitCodeThread");
    p.holds(code, 55);
    p.print("suspended thread and ExitThread ok\r\n");

    // THREADS workers, the suspended one and the one that waits have attached; all but the last have detached
    for function in ["mains", "callbacks"] {
        for (reason, count) in [(1, 1), (2, THREADS + 2), (3, THREADS + 1)] {
            p.push(reason);
            p.call(function);
            p.put(&[0x83, 0xC4, 0x04]); // cdecl
            p.expect(count);
        }
    }
    p.print("DllMain and TLS callbacks of threads ok\r\n");
    let name = p.text(DLL);
    p.address(&[0x68], name);
    p.call("GetModuleHandleA");
    p.put(&[0x50]);
    p.call("DisableThreadLibraryCalls");
    p.expect(1);
    p.thread(suspended, 0, 0, more, id);
    p.on("WaitForSingleObject", more, &[INFINITE]);
    p.expect(0);
    for (function, count) in [("mains", THREADS + 2), ("callbacks", THREADS + 3)] {
        p.push(2);
        p.call(function);
        p.put(&[0x83, 0xC4, 0x04]);
        p.expect(count);
    }
    p.print("DisableThreadLibraryCalls ok\r\n");

    // nothing here may hang or reach outside the program
    p.with("WaitForSingleObject", &[0, INFINITE]);
    p.expect(u32::MAX);
    p.with("WaitForMultipleObjects", &[2, 0xFFFF_FFF0, 1, INFINITE]);
    p.expect(u32::MAX);
    p.with("WaitForMultipleObjects", &[65, 0x1000, 1, INFINITE]);
    p.expect(u32::MAX);
    p.with("EnterCriticalSection", &[0xFFFF_FFF0]);
    p.print("bad waits refused\r\n");
    p.number(&[0xB8], 7);
    p.put(&[0xC3]); // ends the program while a thread still waits
    p.file(false)
}

/// A thread that jumps to nowhere ends the whole program, also while the first one waits for good.
pub fn thread_fault() -> Vec<u8> {
    let mut p = Program::new(EXTRA);
    let (handle, id) = (p.space(4), p.space(4));
    // start address: a place with nothing
    p.thread(0xF000_0000u32.wrapping_sub(BASE), 0, 0, handle, id);
    p.on("WaitForSingleObject", handle, &[INFINITE]);
    p.with("Sleep", &[INFINITE]);
    p.put(&[0xC3]);
    p.file(false)
}
