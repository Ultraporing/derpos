//! The 32 bit Windows test programs of the regression test: PE32 console programs built by hand (code, imports,
//! base relocations), so that no 32 bit toolchain is needed. They are linked for 0x80000000, where no program may
//! lie, so that the loader has to move them.

const BASE: u32 = 0x8000_0000;
const TEXT: u32 = 0x1000;
const DATA: u32 = 0x2000;
const RELOC: u32 = 0x3000;
const SIZE: u32 = 0x4000;
const HEADERS: usize = 0x200;

mod dll;
mod load;
mod seh;
mod threads;
mod window;
pub use dll::{failing_dll, failing_program, library, library_user};
pub use load::{dependency, flags, loader, plugin, waiting};
pub use seh::{exceptions, looping_handlers, raising_callback_library, raising_handler, raising_library};
pub use threads::{last_thread, stopped_threads, thread_fault, thread_library, threads};
pub use window::{dialogs, window};

const KERNEL32: &[&str] = &[
    "ExitProcess",
    "GetStdHandle",
    "WriteFile",
    "ReadFile",
    "CreateFileA",
    "CloseHandle",
    "DeleteFileA",
    "GetCommandLineA",
    "GetLastError",
    "SetLastError",
    "GetProcessHeap",
    "HeapAlloc",
    "GetModuleHandleA",
];

struct Program {
    code: Vec<u8>,
    data: Vec<u8>,
    /// Places in the code that hold an address of the image.
    fixes: Vec<usize>,
    imports: Vec<(&'static str, &'static str)>,
    /// Where the address of import `i` is put.
    slots: Vec<u32>,
    directory: u32,
    /// Places in the data that hold an address of the image.
    data_fixes: Vec<usize>,
    /// A DLL: its export directory (place and size) and its TLS directory.
    dll: bool,
    exports: (u32, u32),
    tls: u32,
    /// The resource directory: place and size.
    resources: (u32, u32),
    written: u32,
    checks: u8,
}

impl Program {
    fn new(extra: &[(&'static str, &'static str)]) -> Program {
        let mut imports: Vec<_> = KERNEL32.iter().map(|&n| ("KERNEL32.dll", n)).collect();
        imports.extend_from_slice(extra);
        let mut p = Program {
            code: Vec::new(),
            data: Vec::new(),
            fixes: Vec::new(),
            imports,
            slots: Vec::new(),
            directory: DATA,
            data_fixes: Vec::new(),
            dll: false,
            exports: (0, 0),
            tls: 0,
            resources: (0, 0),
            written: 0,
            checks: 10,
        };
        p.import_table();
        p.written = p.space(4);
        p
    }

    fn space(&mut self, n: usize) -> u32 {
        self.data.resize(self.data.len().next_multiple_of(4), 0);
        let at = BASE + DATA + self.data.len() as u32;
        self.data.resize(self.data.len() + n, 0);
        at
    }

    fn text(&mut self, text: &str) -> u32 {
        let at = self.space(text.len() + 1);
        let from = (at - BASE - DATA) as usize;
        self.data[from..from + text.len()].copy_from_slice(text.as_bytes());
        at
    }

    fn set(&mut self, at: usize, value: u32) {
        self.data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// One descriptor, lookup table and address table for every DLL (imports of one DLL are next to each other).
    fn import_table(&mut self) {
        let imports = self.imports.clone();
        let groups: Vec<_> = imports.chunk_by(|a, b| a.0 == b.0).collect();
        self.data = vec![0; (groups.len() + 1) * 20];
        for (i, group) in groups.iter().enumerate() {
            let dll = self.text(group[0].0) - BASE;
            let lookup = self.space((group.len() + 1) * 4) - BASE - DATA;
            let slots = self.space((group.len() + 1) * 4) - BASE - DATA;
            for (j, (_, function)) in group.iter().enumerate() {
                let value = match function.strip_prefix('#') {
                    Some(number) => 0x8000_0000 | number.parse::<u32>().expect("an ordinal"),
                    None => {
                        // the hint, then the name
                        let name = self.space(function.len() + 3) - BASE - DATA;
                        let from = name as usize + 2;
                        self.data[from..from + function.len()].copy_from_slice(function.as_bytes());
                        DATA + name
                    }
                };
                self.set(lookup as usize + j * 4, value);
                self.set(slots as usize + j * 4, value);
                self.slots.push(BASE + DATA + slots + j as u32 * 4);
            }
            self.set(i * 20, DATA + lookup);
            self.set(i * 20 + 12, dll);
            self.set(i * 20 + 16, DATA + slots);
        }
    }

    fn put(&mut self, bytes: &[u8]) {
        self.code.extend_from_slice(bytes);
    }

    /// An instruction that ends in a 32 bit number.
    fn number(&mut self, opcode: &[u8], value: u32) {
        self.put(opcode);
        self.put(&value.to_le_bytes());
    }

    /// The same with an address of the image, which gets a relocation.
    fn address(&mut self, opcode: &[u8], value: u32) {
        self.put(opcode);
        self.fixes.push(self.code.len());
        self.put(&value.to_le_bytes());
    }

    fn push(&mut self, value: u32) {
        self.number(&[0x68], value);
    }

    fn call(&mut self, function: &str) {
        let i = self.imports.iter().position(|f| f.1 == function).expect("an import of the test program");
        self.address(&[0xFF, 0x15], self.slots[i]);
    }

    /// Ends the program with a code of its own unless the flags say "equal".
    fn expect_equal(&mut self) {
        self.checks += 1;
        let code = self.checks;
        self.put(&[0x74, 0x08, 0x6A, code]);
        self.call("ExitProcess");
    }

    fn expect(&mut self, value: u32) {
        self.number(&[0x3D], value); // cmp eax, value
        self.expect_equal();
    }

    /// WriteFile(EBX, text, length, &written, 0)
    fn print(&mut self, text: &str) {
        let at = self.text(text);
        self.push(0);
        self.address(&[0x68], self.written);
        self.push(text.len() as u32);
        self.address(&[0x68], at);
        self.put(&[0x53]);
        self.call("WriteFile");
        self.expect(1);
    }

    /// CreateFileA(name, access, 0, 0, disposition, normal, 0)
    fn open(&mut self, name: u32, access: u32, disposition: u32) {
        for value in [0, 0x80, disposition, 0, 0, access] {
            self.push(value);
        }
        self.address(&[0x68], name);
        self.call("CreateFileA");
    }

    /// ReadFile or WriteFile of `length` bytes on the handle in ESI.
    fn transfer(&mut self, function: &str, buffer: u32, length: u32) {
        self.push(0);
        self.address(&[0x68], self.written);
        self.push(length);
        self.address(&[0x68], buffer);
        self.put(&[0x56]);
        self.call(function);
        self.expect(1);
        self.address(&[0x81, 0x3D], self.written);
        self.put(&length.to_le_bytes());
        self.expect_equal();
    }

    fn close(&mut self) {
        self.put(&[0x56]);
        self.call("CloseHandle");
        self.expect(1);
    }

    fn file(mut self, broken_imports: bool) -> Vec<u8> {
        assert!(self.code.len() <= 0x1000 && self.data.len() <= 0x1000);
        let mut reloc = Vec::new();
        for (page, fixes) in [(TEXT, &self.fixes), (DATA, &self.data_fixes)] {
            if fixes.is_empty() && page != TEXT {
                continue;
            }
            reloc.extend_from_slice(&page.to_le_bytes());
            let entries = fixes.len().next_multiple_of(2);
            reloc.extend_from_slice(&(8 + entries as u32 * 2).to_le_bytes());
            for i in 0..entries {
                let entry = fixes.get(i).map_or(0, |&at| 0x3000 | at as u16);
                reloc.extend_from_slice(&entry.to_le_bytes());
            }
        }
        if broken_imports {
            self.directory = SIZE - 4;
        }
        let mut file = vec![0u8; HEADERS];
        let mut put = |at: usize, value: u32, size: usize| {
            file[at..at + size].copy_from_slice(&value.to_le_bytes()[..size]);
        };
        put(0, 0x5A4D, 2);
        put(0x3C, 0x40, 4);
        put(0x40, 0x4550, 4);
        put(0x44, 0x14C, 2);
        put(0x46, 3, 2);
        put(0x54, 0xE0, 2);
        put(0x56, if self.dll { 0x2102 } else { 0x102 }, 2);
        const OPTIONAL: usize = 0x58;
        let fields = [(0, 0x10B, 2), (16, TEXT, 4), (28, BASE, 4), (32, 0x1000, 4), (36, 0x200, 4), (56, SIZE, 4)];
        let rest = [(60, HEADERS as u32, 4), (68, 3, 2), (92, 16, 4), (104, self.directory, 4), (108, 40, 4)];
        let moves = [(136, RELOC, 4), (140, reloc.len() as u32, 4)];
        let resources = [(112, self.resources.0, 4), (116, self.resources.1, 4)];
        let (exports, size) = self.exports;
        let tables =
            [(96, exports, 4), (100, size, 4), (168, self.tls, 4), (172, if self.tls == 0 { 0 } else { 24 }, 4)];
        for (at, value, size) in fields.into_iter().chain(rest).chain(moves).chain(tables).chain(resources) {
            put(OPTIONAL + at, value, size);
        }
        let mut raw = HEADERS;
        let sections =
            [(TEXT, &self.code, 0x6000_0020u32), (DATA, &self.data, 0xC000_0040), (RELOC, &reloc, 0x4200_0040)];
        for (i, (rva, bytes, flags)) in sections.into_iter().enumerate() {
            let header = OPTIONAL + 0xE0 + i * 40;
            let length = bytes.len().next_multiple_of(0x200);
            for (at, value) in [(8, bytes.len()), (12, rva as usize), (16, length), (20, raw), (36, flags as usize)] {
                put(header + at, value as u32, 4);
            }
            raw += length;
        }
        for bytes in [&self.code, &self.data, &reloc] {
            let end = file.len() + bytes.len().next_multiple_of(0x200);
            file.extend_from_slice(bytes);
            file.resize(end, 0);
        }
        file
    }
}

/// Console, thread environment block, heap, files, last error, command line, a bad pointer; returns 7.
pub fn program() -> Vec<u8> {
    let mut p = Program::new(&[]);
    p.push(-11i32 as u32);
    p.call("GetStdHandle");
    p.put(&[0x89, 0xC3]); // mov ebx, eax
    p.print("hello from 32 bit Windows\r\n");
    // fs:[18h] is the block itself, the process block names the image
    p.number(&[0x64, 0xA1], 0x18);
    p.put(&[0x64, 0x39, 0x05, 0x18, 0, 0, 0]); // cmp fs:[18h], eax
    p.expect_equal();
    p.push(0);
    p.call("GetModuleHandleA");
    p.put(&[0x89, 0xC6]); // mov esi, eax
    p.number(&[0x64, 0xA1], 0x30);
    p.put(&[0x39, 0x70, 0x08]); // cmp [eax+8], esi
    p.expect_equal();
    p.print("environment block ok\r\n");
    // a heap block is written to a file and read back into another place
    p.push(64);
    p.push(8);
    p.call("GetProcessHeap");
    p.put(&[0x50]);
    p.call("HeapAlloc");
    p.put(&[0x89, 0xC7, 0xC7, 0x07]); // mov edi, eax; mov dword [edi], ...
    p.put(b"heap");
    let name = p.text("W32.TXT");
    let buffer = p.space(8);
    p.open(name, 0x4000_0000, 2);
    p.put(&[0x89, 0xC6, 0x8B, 0x07]); // mov esi, eax; mov eax, [edi]
    p.address(&[0xA3], buffer);
    p.transfer("WriteFile", buffer, 4);
    p.close();
    p.address(&[0xC7, 0x05], buffer);
    p.put(&[0; 4]);
    p.open(name, 0x8000_0000, 3);
    p.put(&[0x89, 0xC6]);
    p.transfer("ReadFile", buffer, 4);
    p.close();
    p.address(&[0xA1], buffer);
    p.put(&[0x3B, 0x07]); // cmp eax, [edi]
    p.expect_equal();
    p.address(&[0x68], name);
    p.call("DeleteFileA");
    p.expect(1);
    p.open(name, 0x8000_0000, 3);
    p.expect(u32::MAX);
    p.print("file ok\r\n");
    p.push(1234);
    p.call("SetLastError");
    p.call("GetLastError");
    p.expect(1234);
    p.number(&[0x64, 0xA1], 0x34);
    p.expect(1234);
    // a pointer outside the program's memory is an error, not a fault of the kernel
    p.push(0);
    p.address(&[0x68], p.written);
    p.push(16);
    p.push(0xFFFF_FFF0);
    p.put(&[0x53]);
    p.call("WriteFile");
    p.expect(0);
    p.print("bad pointer refused\r\n");
    p.call("GetCommandLineA");
    p.put(&[0x89, 0xC6, 0x31, 0xC9]); // mov esi, eax; xor ecx, ecx
    p.put(&[0x80, 0x3C, 0x0E, 0x00, 0x74, 0x03, 0x41, 0xEB, 0xF7]); // the length, up to the NUL
    p.push(0);
    p.address(&[0x68], p.written);
    p.put(&[0x51, 0x56, 0x53]); // push ecx, esi, ebx
    p.call("WriteFile");
    p.print("\r\n");
    p.number(&[0xB8], 7);
    p.put(&[0xC3]); // the entry point returns
    p.file(false)
}

/// Calls a function DerpOS does not provide to 32 bit programs.
pub fn unknown_import() -> Vec<u8> {
    let mut p = Program::new(&[("USER32.dll", "MessageBeep")]);
    p.call("MessageBeep");
    p.put(&[0xC3]);
    p.file(false)
}

/// Writes to an address it does not have: the program ends, the system goes on.
pub fn fault() -> Vec<u8> {
    let mut p = Program::new(&[]);
    p.number(&[0xA3], 0xF000_0000);
    p.put(&[0xC3]);
    p.file(false)
}

/// An import directory that reaches past the image.
pub fn broken() -> Vec<u8> {
    let mut p = Program::new(&[]);
    p.put(&[0xC3]);
    p.file(true)
}
