//! The 16 bit Windows test programs of the regression test: NE files built by hand (code segment, automatic data
//! segment, relocations, imports by ordinal), so that no 16 bit toolchain and no file of Microsoft's is needed.

mod apps;
mod dialogs;
mod resources;
mod rest;

pub use apps::{startup, use_after_free, window};
pub use dialogs::{code_write, damaged_resources, dialog, formats};
pub use rest::{loaded, modeless};

/// Iterations of the loop that the timer has to interrupt many times.
const SPINS: u32 = 20_000_000;

#[derive(Clone, Copy, PartialEq)]
enum Target {
    /// The selector of the data segment.
    DataSelector,
    /// A far pointer to this offset of the code segment.
    Code(u16),
    /// A far pointer to an imported function: module (from 1) and ordinal.
    Import(u16, u16),
    /// A far pointer to an imported function by name: module (from 1) and name.
    Name(u16, &'static str),
    /// A far pointer through the entry table (a movable segment): ordinal (from 1).
    Entry(u16),
}

#[derive(Default)]
struct Program {
    code: Vec<u8>,
    data: Vec<u8>,
    fixes: Vec<(u16, Target)>,
    /// Places of `jne fail` whose distance is filled in at the end.
    fails: Vec<usize>,
    /// Offsets in the code segment that the entry table names.
    entries: Vec<u16>,
    /// Type, id and data of each resource.
    resources: Vec<(u16, u16, Vec<u8>)>,
}

impl Program {
    fn put(&mut self, bytes: &[u8]) {
        self.code.extend_from_slice(bytes);
    }

    fn word(&mut self, opcode: &[u8], value: u16) {
        self.put(opcode);
        self.put(&value.to_le_bytes());
    }

    fn text(&mut self, text: &str) -> u16 {
        let at = self.data.len() as u16;
        self.data.extend_from_slice(text.as_bytes());
        self.data.push(0);
        at
    }

    /// push ds; push offset
    fn push_far(&mut self, offset: u16) {
        self.put(&[0x1E]);
        self.word(&[0x68], offset);
    }

    fn call(&mut self, target: Target) {
        self.put(&[0x9A]);
        self.fixes.push((self.code.len() as u16, target));
        self.put(&[0xFF; 4]);
    }

    /// Leaves with exit code 1 unless AX is `value`.
    fn expect(&mut self, value: u16) {
        self.word(&[0x3D], value);
        self.jne_fail();
    }

    fn jne_fail(&mut self) {
        self.put(&[0x0F, 0x85]);
        self.fails.push(self.code.len());
        self.put(&[0; 2]);
    }

    fn exit(&mut self, code: u8) {
        self.word(&[0xB8], 0x4C00 | code as u16);
        self.put(&[0xCD, 0x21]);
    }

    fn debug(&mut self, text: &str) {
        let at = self.text(text);
        self.push_far(at);
        self.call(Target::Import(1, 115));
    }

    /// The NE file. `chain_loop` makes a relocation chain that points to itself.
    fn file(mut self, chain_loop: bool) -> Vec<u8> {
        let fail = self.code.len();
        self.exit(1);
        for at in std::mem::take(&mut self.fails) {
            let distance = (fail - (at + 2)) as u16;
            self.code[at..at + 2].copy_from_slice(&distance.to_le_bytes());
        }
        // one relocation record per target; the places of one target are chained through the code
        let mut records: Vec<(Target, u16)> = Vec::new();
        for &(at, target) in self.fixes.iter().rev() {
            let at_usize = at as usize;
            match records.iter_mut().find(|r| r.0 == target) {
                Some(record) => {
                    self.code[at_usize..at_usize + 2].copy_from_slice(&record.1.to_le_bytes());
                    record.1 = at;
                }
                None => {
                    self.code[at_usize..at_usize + 2].copy_from_slice(&[0xFF; 2]);
                    records.push((target, at));
                }
            }
        }
        if chain_loop {
            let at = records[0].1;
            self.code[at as usize..at as usize + 2].copy_from_slice(&at.to_le_bytes());
        }
        const NE: usize = 0x40;
        const MODULES: [&str; 3] = ["KERNEL", "USER", "GDI"];
        // the imported names: the modules', then the functions imported by name
        let mut names = vec![0u8];
        let mut name = |text: &str| {
            let at = names.len() as u16;
            names.push(text.len() as u8);
            names.extend_from_slice(text.as_bytes());
            at
        };
        let modules: Vec<u16> = MODULES.iter().map(|m| name(m)).collect();
        let mut table = (records.len() as u16).to_le_bytes().to_vec();
        for (target, at) in records {
            let (kind, flags, first, second) = match target {
                Target::DataSelector => (2, 0, 2, 0),
                Target::Code(offset) => (3, 0, 1, offset),
                Target::Import(module, ordinal) => (3, 1, module, ordinal),
                Target::Name(module, function) => (3, 2, module, name(function)),
                Target::Entry(ordinal) => (3, 0, 0xFF, ordinal),
            };
            table.extend_from_slice(&[kind, flags]);
            for value in [at, first, second] {
                table.extend_from_slice(&value.to_le_bytes());
            }
        }

        let mut out = vec![0u8; NE + 0x40];
        out[..2].copy_from_slice(b"MZ");
        out[0x3C] = NE as u8;
        out[NE..NE + 2].copy_from_slice(b"NE");
        let set = |out: &mut Vec<u8>, at: usize, value: u16| {
            out[NE + at..NE + at + 2].copy_from_slice(&value.to_le_bytes());
        };
        let segment_table = out.len();
        out.resize(segment_table + 16, 0);
        let references = out.len();
        for module in modules {
            out.extend_from_slice(&module.to_le_bytes());
        }
        let names_at = out.len();
        out.extend_from_slice(&names);
        // the entry table: one bundle of movable entries (exported, int 3Fh, segment 1, offset)
        let entry_table = out.len();
        if !self.entries.is_empty() {
            out.extend_from_slice(&[self.entries.len() as u8, 0xFF]);
            for offset in &self.entries {
                out.extend_from_slice(&[1, 0xCD, 0x3F, 1]);
                out.extend_from_slice(&offset.to_le_bytes());
            }
        }
        out.push(0);
        let entry_length = out.len() - entry_table;
        // header: automatic data segment 2, heap, stack, CS:IP = 1:0, SS:SP = 2:0, 2 segments, 3 modules
        for (at, value) in [(0x0E, 2), (0x10, 0x400), (0x12, 0x1000), (0x14, 0), (0x16, 1), (0x18, 0), (0x1A, 2)] {
            set(&mut out, at, value);
        }
        for (at, value) in [(0x1C, 2), (0x1E, MODULES.len() as u16), (0x32, 4)] {
            set(&mut out, at, value);
        }
        let resource_table = self.resource_table(&mut out);
        set(&mut out, 0x24, (resource_table - NE) as u16);
        let resources_end = (out.len() - NE) as u16;
        set(&mut out, 0x26, resources_end);
        set(&mut out, 0x04, (entry_table - NE) as u16);
        set(&mut out, 0x06, entry_length as u16);
        set(&mut out, 0x22, (segment_table - NE) as u16);
        set(&mut out, 0x28, (references - NE) as u16);
        set(&mut out, 0x2A, (names_at - NE) as u16);
        out[NE + 0x36] = 2; // Windows
        let relocations: &[u8] = &table;
        for (i, (data, flags, extra)) in
            [(&self.code, 0x0100u16, relocations), (&self.data, 0x0001, &[][..])].into_iter().enumerate()
        {
            out.resize(out.len().next_multiple_of(16), 0);
            let at = segment_table + i * 8;
            let sector = (out.len() / 16) as u16;
            for (j, value) in [sector, data.len() as u16, flags, data.len() as u16].into_iter().enumerate() {
                out[at + j * 2..at + j * 2 + 2].copy_from_slice(&value.to_le_bytes());
            }
            out.extend_from_slice(data);
            out.extend_from_slice(extra);
        }
        self.resource_data(&mut out, resource_table);
        out
    }
}

/// `ZNE16.EXE`: calls KERNEL and USER functions, a far call inside its segment, keeps DS, ES, FS and GS over many timer
/// interrupts and ends with exit code 7 (1 if anything is not as expected).
pub fn program() -> Vec<u8> {
    let mut p = Program::default();
    let hello = p.text("hello from 16 bit");
    let buffer = p.data.len() as u16;
    p.data.resize(p.data.len() + 32, 0);
    let marker = p.data.len() as u16;
    p.data.push(0x5A);
    let text = p.text("a box from 16 bit");
    let caption = p.text("NE16");
    p.put(&[0xB8]); // mov ax, SEG data
    p.fixes.push((p.code.len() as u16, Target::DataSelector));
    p.put(&[0xFF, 0xFF, 0x8E, 0xC0]); // mov es, ax
    p.put(&[0x8E, 0xE0, 0x8E, 0xE8]); // mov fs, ax; mov gs, ax
    p.call(Target::Import(1, 3)); // GetVersion
    p.expect(0x0A03);
    p.push_far(buffer);
    p.push_far(hello);
    p.call(Target::Import(1, 88)); // lstrcpy
    p.expect(buffer);
    p.push_far(buffer);
    p.call(Target::Import(1, 90)); // lstrlen
    p.expect(17);
    p.push_far(buffer);
    p.call(Target::Import(1, 115)); // OutputDebugString, the same chain as the other call to it
    p.debug("\n");
    // the function at the end of this code: its offset is known once everything before it is
    p.put(&[0x9A]);
    let helper_fix = p.code.len();
    p.put(&[0xFF; 4]);
    p.expect(0x1234);
    p.put(&[0x66, 0xB9]); // mov ecx, SPINS
    p.put(&SPINS.to_le_bytes());
    let spin = p.code.len();
    p.word(&[0x80, 0x3E], marker); // cmp byte [marker], 5Ah
    p.put(&[0x5A]);
    p.jne_fail();
    p.word(&[0x26, 0x80, 0x3E], marker); // the same through ES
    p.put(&[0x5A]);
    p.jne_fail();
    for prefix in [0x64, 0x65] {
        p.word(&[prefix, 0x80, 0x3E], marker); // and through FS and GS
        p.put(&[0x5A]);
        p.jne_fail();
    }
    p.put(&[0x66, 0x49]); // dec ecx
    let back = (spin as isize - (p.code.len() as isize + 2)) as i8;
    p.put(&[0x75, back as u8]); // jnz
    p.debug("segments kept\n");
    p.put(&[0x6A, 0x00]); // push 0 (no owner window)
    p.push_far(text);
    p.push_far(caption);
    p.put(&[0x6A, 0x00]); // push MB_OK
    p.call(Target::Import(2, 1)); // MessageBox
    p.expect(1);
    p.exit(7);
    let helper = p.code.len() as u16;
    p.word(&[0xB8], 0x1234);
    p.put(&[0xCB]); // retf
    p.fixes.push((helper_fix as u16, Target::Code(helper)));
    p.file(false)
}

/// A program that tries `body`, which must end it; else it says so.
fn hostile(body: &[u8]) -> Vec<u8> {
    let mut p = Program::default();
    p.debug("about to try\n");
    p.put(body);
    p.debug("NOT STOPPED\n");
    p.exit(0);
    p.file(false)
}

/// `ZNEGP.EXE`: reads behind the end of its data segment (QEMU does not check limits: the page fault stops it there).
pub fn over_limit() -> Vec<u8> {
    hostile(&[0xA0, 0x00, 0xF0]) // mov al, [0F000h]
}

/// `ZNEKS.EXE`: loads the kernel's data selector.
pub fn kernel_selector() -> Vec<u8> {
    hostile(&[0xB8, 0x10, 0x00, 0x8E, 0xD8]) // mov ax, 10h; mov ds, ax
}

/// `ZNEINT.EXE`: raises `int 80h` itself, outside the thunks.
pub fn own_interrupt() -> Vec<u8> {
    hostile(&[0x66, 0xB8, 0x01, 0x00, 0x00, 0x00, 0xCD, 0x80]) // mov eax, 1; int 80h
}

/// `ZNEBAD.EXE`: a relocation chain that loops.
pub fn chain_loop() -> Vec<u8> {
    let mut p = Program::default();
    p.debug("NOT STOPPED\n");
    p.exit(0);
    p.file(true)
}

/// `ZNEIMP.EXE`: imports a function that does not exist.
pub fn unknown_import() -> Vec<u8> {
    let mut p = Program::default();
    p.text("x");
    p.call(Target::Import(2, 999));
    p.exit(0);
    p.file(false)
}
