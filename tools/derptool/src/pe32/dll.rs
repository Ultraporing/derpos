//! A test DLL for 32 bit programs and the programs that use it: exports by name, by number and forwarded, `DllMain`,
//! `__declspec(thread)` data with a TLS callback.

use super::{BASE, DATA, Program, TEXT};

impl Program {
    /// Code from here on is the function `name` of the DLL.
    pub(super) fn function(&self) -> u32 {
        TEXT + self.code.len() as u32
    }

    /// A value in the data that is an address of the image.
    pub(super) fn pointer(&mut self, at: usize, address: u32) {
        self.set(at, address);
        self.data_fixes.push(at);
    }

    /// The thread local storage: a block of the number 5 and 4 zero bytes, and a callback.
    pub(super) fn thread_data(&mut self, callback: u32, index: u32) {
        let template = self.space(4);
        self.set((template - BASE - DATA) as usize, 5);
        let callbacks = self.space(8);
        self.pointer((callbacks - BASE - DATA) as usize, BASE + callback);
        let directory = self.space(24);
        let at = (directory - BASE - DATA) as usize;
        for (i, value) in [template, template + 4, index, callbacks].into_iter().enumerate() {
            self.pointer(at + i * 4, value);
        }
        self.set(at + 16, 4);
        self.tls = directory - BASE;
    }

    /// The export directory: `functions` are numbered from 1, a `Err` one is forwarded.
    pub(super) fn export_table(&mut self, functions: &[(&str, Result<u32, &str>)]) {
        let start = self.space(40);
        let count = functions.len();
        let addresses = self.space(count * 4) - BASE - DATA;
        let names = self.space(count * 4) - BASE - DATA;
        let ordinals = self.space(count * 2) - BASE - DATA;
        // the names must be sorted
        let mut sorted: Vec<usize> = (0..count).collect();
        sorted.sort_by_key(|&i| functions[i].0);
        for (slot, &i) in sorted.iter().enumerate() {
            let name = self.text(functions[i].0) - BASE;
            self.set(names as usize + slot * 4, name);
            let at = ordinals as usize + slot * 2;
            self.data[at..at + 2].copy_from_slice(&(i as u16).to_le_bytes());
        }
        for (i, (_, target)) in functions.iter().enumerate() {
            let rva = match target {
                Ok(rva) => *rva,
                Err(forward) => self.text(forward) - BASE,
            };
            self.set(addresses as usize + i * 4, rva);
        }
        let at = (start - BASE - DATA) as usize;
        let count = count as u32;
        for (offset, value) in [(16, 1), (20, count), (24, count)] {
            self.set(at + offset, value);
        }
        for (offset, value) in [(28, addresses), (32, names), (36, ordinals)] {
            self.set(at + offset, DATA + value);
        }
        let end = DATA + self.data.len() as u32;
        self.exports = (start - BASE, end - (start - BASE));
    }
}

/// `Z32LIB.DLL`: `DllMain` and a TLS callback note that they ran, and functions that say so.
pub fn library() -> Vec<u8> {
    let mut p = Program::new(&[]);
    p.dll = true;
    let (attached, called, index) = (p.space(4), p.space(4), p.space(4));
    // DllMain(module, reason, reserved)
    p.address(&[0xC7, 0x05], attached);
    p.put(&1u32.to_le_bytes());
    p.number(&[0xB8], 1);
    p.put(&[0xC2, 0x0C, 0x00]);
    let callback = p.function();
    p.put(&[0x83, 0x7C, 0x24, 0x08, 0x01, 0x75, 0x06]); // cmp dword [esp+8], 1; jne over
    p.address(&[0xFF, 0x05], called);
    p.put(&[0xC2, 0x0C, 0x00]);
    let answer = p.function();
    p.address(&[0xA1], attached);
    p.put(&[0x6B, 0xC0, 0x2A, 0xC3]); // imul eax, eax, 42
    let thread = p.function();
    p.number(&[0x64, 0xA1], 0x2C);
    p.address(&[0x8B, 0x0D], index);
    p.put(&[0x8B, 0x04, 0x88, 0x8B, 0x00, 0xC3]); // mov eax, [eax+ecx*4]; mov eax, [eax]
    let callbacks = p.function();
    p.address(&[0xA1], called);
    p.put(&[0xC3]);
    p.thread_data(callback, index);
    p.export_table(&[
        ("answer", Ok(answer)),
        ("thread_value", Ok(thread)),
        ("callbacks", Ok(callbacks)),
        ("last_error", Err("KERNEL32.SetLastError")),
    ]);
    p.file(false)
}

/// Uses the functions of the DLL by name, by number, forwarded and by `GetProcAddress`; returns 7.
pub fn library_user() -> Vec<u8> {
    let lib = "z32lib.dll";
    let mut p = Program::new(&[
        ("z32lib.dll", "answer"),
        ("z32lib.dll", "thread_value"),
        ("z32lib.dll", "callbacks"),
        ("z32lib.dll", "#4"),
        ("KERNEL32.dll", "GetProcAddress"),
        ("KERNEL32.dll", "TlsAlloc"),
        ("KERNEL32.dll", "TlsSetValue"),
        ("KERNEL32.dll", "TlsGetValue"),
    ]);
    p.push(-11i32 as u32);
    p.call("GetStdHandle");
    p.put(&[0x89, 0xC3]); // mov ebx, eax
    p.call("answer");
    p.expect(42);
    p.call("thread_value");
    p.expect(5);
    p.call("callbacks");
    p.expect(1);
    p.print("DllMain and TLS ok\r\n");
    p.push(77);
    p.call("#4");
    p.call("GetLastError");
    p.expect(77);
    p.print("ordinal and forwarder ok\r\n");
    let name = p.text(lib);
    p.address(&[0x68], name);
    p.call("GetModuleHandleA");
    p.put(&[0x89, 0xC6]); // mov esi, eax
    for (function, value) in [("answer", 42), ("thread_value", 5)] {
        let function = p.text(function);
        p.address(&[0x68], function);
        p.put(&[0x56]); // push esi
        p.call("GetProcAddress");
        p.put(&[0xFF, 0xD0]); // call eax
        p.expect(value);
    }
    p.print("GetProcAddress ok\r\n");
    p.call("TlsAlloc");
    p.put(&[0x89, 0xC6]);
    p.push(1234);
    p.put(&[0x56]);
    p.call("TlsSetValue");
    p.put(&[0x56]);
    p.call("TlsGetValue");
    p.expect(1234);
    p.print("TLS slots ok\r\n");
    p.number(&[0xB8], 7);
    p.put(&[0xC3]);
    p.file(false)
}

/// `Z32NO.DLL`: its `DllMain` says no.
pub fn failing_dll() -> Vec<u8> {
    let mut p = Program::new(&[]);
    p.dll = true;
    p.put(&[0x31, 0xC0, 0xC2, 0x0C, 0x00]); // xor eax, eax; ret 12
    p.export_table(&[("nothing", Ok(TEXT))]);
    p.file(false)
}

/// A program that needs it: it must not get to its first instruction.
pub fn failing_program() -> Vec<u8> {
    let mut p = Program::new(&[("z32no.dll", "nothing")]);
    p.push(-11i32 as u32);
    p.call("GetStdHandle");
    p.put(&[0x89, 0xC3]);
    p.print("NOT STOPPED\r\n");
    p.put(&[0xC3]);
    p.file(false)
}
