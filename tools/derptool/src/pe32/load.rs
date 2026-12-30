//! Test programs for `LoadLibrary`, `GetProcAddress` and `FreeLibrary` of 32 bit programs: a plugin that needs another
//! DLL, has `__declspec(thread)` data and forwards to a third one.

use super::{BASE, DATA, Program, TEXT};

const INFINITE: u32 = u32::MAX;

impl Program {
    /// Ends the program unless EAX is not 0.
    fn given(&mut self) {
        self.put(&[0x85, 0xC0, 0x0F, 0x94, 0xC0, 0x0F, 0xB6, 0xC0]); // eax = eax == 0
        self.expect(0);
    }

    /// `DllMain` that says when the process attaches and detaches, and counts by reason at `counts`.
    fn talking_main(&mut self, name: &str, counts: u32) {
        for (reason, what) in [(1, "attach"), (0, "detach")] {
            self.put(&[0x83, 0x7C, 0x24, 0x08, reason]); // cmp dword [esp+8], reason
            let other = self.forward(&[0x0F, 0x85]);
            self.put(&[0x53]); // push ebx
            self.push(-11i32 as u32);
            self.call("GetStdHandle");
            self.put(&[0x89, 0xC3]); // mov ebx, eax
            self.print(&format!("{name} {what}\r\n"));
            self.put(&[0x5B]);
            self.land(other);
        }
        self.put(&[0x8B, 0x44, 0x24, 0x08]); // mov eax, [esp+8]
        self.address(&[0xFF, 0x04, 0x85], counts); // inc dword [counts + eax * 4]
        self.number(&[0xB8], 1);
        self.put(&[0xC2, 0x0C, 0x00]);
    }

    /// CreateEventA(0, manual reset, not set, name)
    fn event(&mut self, name: u32) {
        self.address(&[0x68], name);
        for argument in [0, 1, 0] {
            self.push(argument);
        }
        self.call("CreateEventA");
    }

    /// LoadLibraryA(name)
    fn load_library(&mut self, name: u32) {
        self.address(&[0x68], name);
        self.call("LoadLibraryA");
    }

    /// GetProcAddress of the module in ESI.
    fn procedure(&mut self, name: &str) {
        let name = self.text(name);
        self.address(&[0x68], name);
        self.put(&[0x56]);
        self.call("GetProcAddress");
    }

    fn module_handle(&mut self, name: u32) {
        self.address(&[0x68], name);
        self.call("GetModuleHandleA");
    }

    /// FreeLibrary of the module in ESI.
    fn free_library(&mut self, result: u32) {
        self.put(&[0x56]);
        self.call("FreeLibrary");
        self.expect(result);
    }

    fn last_error(&mut self, code: u32) {
        self.call("GetLastError");
        self.expect(code);
    }
}

/// `Z32DEP.DLL`: what the plugin needs.
pub fn dependency() -> Vec<u8> {
    let mut p = Program::new(&[]);
    p.dll = true;
    let counts = p.space(16);
    p.talking_main("dependency", counts);
    let number = p.function();
    p.number(&[0xB8], 30);
    p.put(&[0xC3]);
    p.export_table(&[("number", Ok(number))]);
    p.file(false)
}

/// `Z32PLG.DLL`
pub fn plugin() -> Vec<u8> {
    let mut p = Program::new(&[("z32dep.dll", "number")]);
    p.dll = true;
    let (counts, index) = (p.space(16), p.space(4));
    p.talking_main("plugin", counts);
    let callback = p.function();
    p.put(&[0xC2, 0x0C, 0x00]);
    // the thread's value (5) and the dependency's number (30)
    let value = p.function();
    p.call("number");
    p.put(&[0x89, 0xC2]); // mov edx, eax
    p.number(&[0x64, 0xA1], 0x2C);
    p.address(&[0x8B, 0x0D], index);
    p.put(&[0x8B, 0x04, 0x88, 0x8B, 0x00, 0x01, 0xD0, 0xC3]); // mov eax, [eax+ecx*4]; mov eax, [eax]; add eax, edx
    // thread attaches * 16 + thread detaches
    let heard = p.function();
    p.address(&[0xA1], counts + 8);
    p.put(&[0xC1, 0xE0, 0x04]); // shl eax, 4
    p.address(&[0x03, 0x05], counts + 12);
    p.put(&[0xC3]);
    p.thread_data(callback, index);
    p.export_table(&[("value", Ok(value)), ("heard", Ok(heard)), ("forwarded", Err("z32lib.answer"))]);
    p.file(false)
}

/// `Z32WAIT.DLL`: its `DllMain` waits for a thread of the program that asks `GetProcAddress` meanwhile. That works
/// only if this needs no loader lock; else the load fails after 5 seconds.
pub fn waiting() -> Vec<u8> {
    let mut p = Program::new(&[
        ("KERNEL32.dll", "CreateEventA"),
        ("KERNEL32.dll", "SetEvent"),
        ("KERNEL32.dll", "WaitForSingleObject"),
    ]);
    p.dll = true;
    let (go, done) = (p.text("z32go"), p.text("z32done"));
    p.put(&[0x83, 0x7C, 0x24, 0x08, 0x01]); // cmp dword [esp+8], 1
    let other = p.forward(&[0x0F, 0x85]);
    p.event(go);
    p.put(&[0x50]); // push eax
    p.call("SetEvent");
    p.push(5000);
    p.event(done);
    p.put(&[0x50]);
    p.call("WaitForSingleObject");
    p.put(&[0x85, 0xC0, 0x0F, 0x94, 0xC0, 0x0F, 0xB6, 0xC0, 0xC2, 0x0C, 0x00]); // return eax == 0
    p.land(other);
    p.number(&[0xB8], 1);
    p.put(&[0xC2, 0x0C, 0x00]);
    p.export_table(&[("nothing", Ok(TEXT))]);
    p.file(false)
}

/// `Z32FLG.EXE`: the flags of `LoadLibraryEx`, the references of `GetModuleHandleEx`, memory among
/// the DLLs and `GetProcAddress` while the loader lock is held; returns 7.
pub fn flags() -> Vec<u8> {
    let mut p = Program::new(&[
        ("KERNEL32.dll", "LoadLibraryA"),
        ("KERNEL32.dll", "LoadLibraryExA"),
        ("KERNEL32.dll", "FreeLibrary"),
        ("KERNEL32.dll", "GetProcAddress"),
        ("KERNEL32.dll", "GetModuleHandleExW"),
        ("KERNEL32.dll", "VirtualAlloc"),
        ("KERNEL32.dll", "CreateThread"),
        ("KERNEL32.dll", "CreateEventA"),
        ("KERNEL32.dll", "SetEvent"),
        ("KERNEL32.dll", "WaitForSingleObject"),
    ]);
    let [ready, thread, module] = [(); 3].map(|()| p.space(4));
    let (library, plugin, waiting) = (p.text("z32lib.dll"), p.text("z32plg.dll"), p.text("z32wait.dll"));
    let (go, done, answer) = (p.text("z32go"), p.text("z32done"), p.text("answer"));
    let wide = p.space(24);
    for (i, c) in "z32lib".bytes().enumerate() {
        p.data[(wide - BASE - DATA) as usize + i * 2] = c;
    }
    p.push(-11i32 as u32);
    p.call("GetStdHandle");
    p.put(&[0x89, 0xC3]); // mov ebx, eax

    // LoadLibraryExA(name, file, flags)
    let ex = |p: &mut Program, name: u32, file: u32, flags: u32| {
        p.push(flags);
        p.push(file);
        p.address(&[0x68], name);
        p.call("LoadLibraryExA");
    };
    for (file, flags, error) in [(0, 1, 50), (0, 2, 50), (0, 0x20, 50), (1, 0, 87), (0, 0x208, 87), (0, 0x800, 126)] {
        ex(&mut p, plugin, file, flags);
        p.expect(0);
        p.last_error(error);
    }
    p.module_handle(plugin);
    p.expect(0);
    ex(&mut p, library, 0, 0x200);
    p.put(&[0x89, 0xC6]); // mov esi, eax
    p.given();
    p.free_library(1);
    p.print("load flags ok\r\n");

    // GetModuleHandleExW(flags, name, &module)
    let handle = |p: &mut Program, flags: u32| {
        p.address(&[0x68], module);
        p.address(&[0x68], wide);
        p.push(flags);
        p.call("GetModuleHandleExW");
        p.expect(1);
    };
    p.load_library(library);
    p.put(&[0x89, 0xC6]);
    handle(&mut p, 2);
    handle(&mut p, 0);
    p.free_library(1);
    p.module_handle(library);
    p.given();
    p.free_library(1);
    p.module_handle(library);
    p.expect(0);
    p.load_library(library);
    p.put(&[0x89, 0xC6]);
    handle(&mut p, 1);
    p.free_library(1);
    p.free_library(1);
    p.module_handle(library);
    p.given();
    p.print("references and pin ok\r\n");

    // the program cannot put memory of its own among the DLLs: VirtualAlloc takes no address it did not reserve
    for argument in [4, 0x3000, 0x1_0000, 0x3001_0000] {
        p.push(argument);
    }
    p.call("VirtualAlloc");
    p.expect(0);
    p.last_error(487);
    p.print("no memory among the DLLs\r\n");

    // a thread that asks GetProcAddress while a DllMain waits for it
    for (event, name) in [(ready, 0), (module, go), (thread, done)] {
        if name == 0 {
            for argument in [0, 0, 1, 0] {
                p.push(argument);
            }
            p.call("CreateEventA");
        } else {
            p.event(name);
        }
        p.address(&[0xA3], event);
    }
    let over = p.forward(&[0xE9]);
    let start = p.function();
    p.address(&[0xFF, 0x35], ready);
    p.call("SetEvent");
    p.push(INFINITE);
    p.address(&[0xFF, 0x35], module);
    p.call("WaitForSingleObject");
    p.address(&[0x68], answer);
    p.module_handle(library);
    p.put(&[0x50]); // push eax
    p.call("GetProcAddress");
    p.given();
    p.address(&[0xFF, 0x35], thread);
    p.call("SetEvent");
    p.put(&[0x31, 0xC0, 0xC2, 0x04, 0x00]); // return 0
    p.land(over);
    for argument in [0, 0, 0] {
        p.push(argument);
    }
    p.address(&[0x68], BASE + start);
    p.push(0);
    p.push(0);
    p.call("CreateThread");
    p.given();
    p.push(INFINITE);
    p.address(&[0xFF, 0x35], ready);
    p.call("WaitForSingleObject");
    p.load_library(waiting);
    p.given();
    p.print("GetProcAddress needs no loader lock\r\n");
    p.number(&[0xB8], 7);
    p.put(&[0xC3]);
    p.file(false)
}

/// `Z32LOAD.EXE`; returns 7.
pub fn loader() -> Vec<u8> {
    let mut p = Program::new(&[
        ("KERNEL32.dll", "LoadLibraryA"),
        ("KERNEL32.dll", "FreeLibrary"),
        ("KERNEL32.dll", "GetProcAddress"),
        ("KERNEL32.dll", "CreateThread"),
        ("KERNEL32.dll", "CreateEventA"),
        ("KERNEL32.dll", "SetEvent"),
        ("KERNEL32.dll", "WaitForSingleObject"),
        ("KERNEL32.dll", "GetExitCodeThread"),
    ]);
    let [ready, go, thread, id, code, value, module] = [(); 7].map(|()| p.space(4));
    let (plugin, library) = (p.text("z32plg"), p.text("z32lib.dll"));

    // a thread: says it runs, waits, and returns what `value` says
    let over = p.forward(&[0xE9]);
    let start = p.function();
    p.address(&[0xFF, 0x35], ready);
    p.call("SetEvent");
    p.push(INFINITE);
    p.address(&[0xFF, 0x35], go);
    p.call("WaitForSingleObject");
    p.address(&[0xFF, 0x15], value);
    p.put(&[0xC2, 0x04, 0x00]);
    p.land(over);

    p.push(-11i32 as u32);
    p.call("GetStdHandle");
    p.put(&[0x89, 0xC3]); // mov ebx, eax
    for event in [ready, go] {
        // manual reset: both threads pass `go` (name, initial state, manual reset, attributes)
        for argument in [0, 0, 1, 0] {
            p.push(argument);
        }
        p.call("CreateEventA");
        p.address(&[0xA3], event);
    }
    let create = |p: &mut Program| {
        p.address(&[0x68], id);
        p.push(0);
        p.push(0);
        p.address(&[0x68], BASE + start);
        p.push(0);
        p.push(0);
        p.call("CreateThread");
        p.address(&[0xA3], thread);
        p.given();
    };
    let join = |p: &mut Program| {
        p.push(INFINITE);
        p.address(&[0xFF, 0x35], thread);
        p.call("WaitForSingleObject");
        p.address(&[0x68], code);
        p.address(&[0xFF, 0x35], thread);
        p.call("GetExitCodeThread");
        p.address(&[0xA1], code);
        p.expect(35);
    };
    // this thread is there before the plugin
    create(&mut p);
    p.push(INFINITE);
    p.address(&[0xFF, 0x35], ready);
    p.call("WaitForSingleObject");

    p.module_handle(plugin);
    p.expect(0);
    p.load_library(plugin);
    p.put(&[0x89, 0xC6]); // mov esi, eax
    p.given();
    p.procedure("value");
    p.address(&[0xA3], value);
    p.address(&[0xFF, 0x15], value);
    p.expect(35);
    p.address(&[0xFF, 0x35], go);
    p.call("SetEvent");
    join(&mut p);
    p.print("loaded, older thread has its data\r\n");
    create(&mut p);
    join(&mut p);
    p.procedure("heard");
    p.put(&[0xFF, 0xD0]); // call eax
    p.expect(0x12);
    p.print("thread notifications ok\r\n");

    // twice loaded, twice freed
    p.load_library(plugin);
    p.put(&[0x39, 0xF0]); // cmp eax, esi
    p.expect_equal();
    p.free_library(1);
    p.address(&[0xFF, 0x15], value);
    p.expect(35);
    p.print("still loaded\r\n");
    p.free_library(1);
    p.module_handle(plugin);
    p.expect(0);
    p.free_library(0);
    p.last_error(126);
    p.print("freed\r\n");

    p.number(&[0xBF], 200); // mov edi, 200
    let again = p.code.len();
    p.load_library(library);
    p.put(&[0x89, 0xC6]);
    p.given();
    p.procedure("thread_value");
    p.put(&[0xFF, 0xD0]);
    p.expect(5);
    p.free_library(1);
    p.put(&[0x4F]); // dec edi
    let back = (again as i64 - (p.code.len() as i64 + 6)) as u32;
    p.number(&[0x0F, 0x85], back);
    p.print("loaded and freed 200 times\r\n");

    for (name, error) in [("z32none.dll", 126), ("z32bad.exe", 193), ("z32no.dll", 1114), ("user32.dll", 126)] {
        let name = p.text(name);
        p.load_library(name);
        p.expect(0);
        p.last_error(error);
        p.module_handle(name);
        p.expect(0);
    }
    p.print("bad libraries refused\r\n");

    let by_path = p.text(".\\z32plg.dll");
    p.load_library(by_path);
    p.put(&[0x89, 0xC6]);
    p.given();
    p.procedure("forwarded");
    p.address(&[0xA3], module);
    p.address(&[0xFF, 0x15], module);
    p.expect(42);
    p.procedure("nothing");
    p.expect(0);
    p.last_error(127);
    p.print("forwarder loaded its DLL\r\n");
    p.number(&[0xB8], 7);
    p.put(&[0xC3]);
    p.file(false)
}
