//! `X86.ELF`, the 32 bit test program of the regression test: a static i386 ELF built by hand, so that no 32 bit
//! toolchain is needed. Without arguments it checks system calls (`int 0x80`) and ends with exit code 7; `jump`,
//! `syscall` and `fault` try things a program must not be able to do and must end it.

pub mod dynamic;

/// Where the file is loaded, as ld links i386 programs.
const BASE: u32 = 0x0804_8000;
const HEADERS: u32 = 52 + 32; // the ELF header and one program header

#[derive(Default)]
struct Asm {
    code: Vec<u8>,
    labels: Vec<(&'static str, usize)>,
    jumps: Vec<(usize, &'static str)>,     // rel32 at this place
    addresses: Vec<(usize, &'static str)>, // the address of a label at this place
}

impl Asm {
    fn put(&mut self, bytes: &[u8]) {
        self.code.extend_from_slice(bytes);
    }

    fn label(&mut self, name: &'static str) {
        self.labels.push((name, self.code.len()));
    }

    /// `opcode` followed by the 32 bit address of `label`.
    fn address(&mut self, opcode: &[u8], label: &'static str) {
        self.put(opcode);
        self.addresses.push((self.code.len(), label));
        self.put(&[0; 4]);
    }

    /// `opcode` followed by the 32 bit distance to `label`.
    fn jump(&mut self, opcode: &[u8], label: &'static str) {
        self.put(opcode);
        self.jumps.push((self.code.len(), label));
        self.put(&[0; 4]);
    }

    fn jne(&mut self, label: &'static str) {
        self.jump(&[0x0F, 0x85], label);
    }

    fn je(&mut self, label: &'static str) {
        self.jump(&[0x0F, 0x84], label);
    }

    /// mov r32, imm32 (register 0..7: eax ecx edx ebx esp ebp esi edi)
    fn mov(&mut self, register: u8, value: u32) {
        self.put(&[0xB8 + register]);
        self.put(&value.to_le_bytes());
    }

    /// write(1, `label`, `length`)
    fn write(&mut self, label: &'static str, length: u32) {
        self.mov(0, 4);
        self.mov(3, 1);
        self.address(&[0xB9], label); // mov ecx, label
        self.mov(2, length);
        self.put(&[0xCD, 0x80]); // int 0x80
    }

    fn exit(&mut self, code: u32) {
        self.mov(0, 1);
        self.mov(3, code);
        self.put(&[0xCD, 0x80]);
    }

    /// int 0x80 with the number in eax
    fn call(&mut self, number: u32) {
        self.mov(0, number);
        self.put(&[0xCD, 0x80]);
    }

    /// Leaves through `bad` unless eax is below the end of a 32 bit program's memory.
    fn in_memory(&mut self) {
        self.cmp_eax(0xC000_0000);
        self.jump(&[0x0F, 0x83], "bad"); // jae
    }

    /// set_thread_area with the descriptor at esp: entry, base esp + 16, limit and flags; `result` is expected.
    fn thread_area(&mut self, entry: u32, flags: u32, result: i32) {
        self.descriptor(entry, flags, false, result);
    }

    /// The same, with a base of 0 (`flat`), so that the segment can stand in for the stack.
    fn descriptor(&mut self, entry: u32, flags: u32, flat: bool, result: i32) {
        self.put(&[0xC7, 0x04, 0x24]); // mov dword [esp], entry
        self.put(&entry.to_le_bytes());
        self.put(&[0x8D, 0x44, 0x24, 0x10]); // lea eax, [esp+16]
        self.put(&[0x89, 0x44, 0x24, 0x04]); // mov [esp+4], eax
        if flat {
            self.put(&[0xC7, 0x44, 0x24, 0x04, 0, 0, 0, 0]);
        }
        self.put(&[0xC7, 0x44, 0x24, 0x08, 0xFF, 0xFF, 0x0F, 0x00]); // the limit: 0xFFFFF pages
        self.put(&[0xC7, 0x44, 0x24, 0x0C]);
        self.put(&flags.to_le_bytes());
        self.put(&[0x89, 0xE3]); // mov ebx, esp
        self.call(243);
        self.cmp_eax(result as u32);
        self.jne("bad");
    }

    /// brk and mmap2 give writable memory below 3 GiB; writev takes 32 bit vectors.
    fn memory(&mut self) {
        self.mov(3, 0);
        self.call(45); // brk(0)
        self.put(&[0x89, 0xC6]); // mov esi, eax
        self.put(&[0x8D, 0x9E, 0x00, 0x30, 0x00, 0x00]); // lea ebx, [esi+0x3000]
        self.call(45);
        self.put(&[0x39, 0xD8]); // cmp eax, ebx
        self.jne("bad");
        self.in_memory();
        self.put(&[0xC7, 0x86, 0x00, 0x20, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00]); // mov dword [esi+0x2000], 5
        for (register, value) in [(3, 0), (1, 0x2000), (2, 3), (6, 0x22), (7, u32::MAX), (5, 0)] {
            self.mov(register, value);
        }
        self.call(192); // mmap2
        self.in_memory();
        self.put(&[0xC7, 0x00, 0x05, 0x00, 0x00, 0x00]); // mov dword [eax], 5
        self.mov(3, 0);
        self.mov(1, 0x8000_0000); // more than a program may have
        self.call(192);
        self.cmp_eax(-22i32 as u32);
        self.jne("bad");
        self.write("t_memory", MEMORY.len() as u32);
        for (label, length) in [("t_vector2", VECTOR[1].len()), ("t_vector1", VECTOR[0].len())] {
            self.put(&[0x68]); // push length
            self.put(&(length as u32).to_le_bytes());
            self.address(&[0x68], label); // push address
        }
        self.mov(3, 1);
        self.put(&[0x89, 0xE1]); // mov ecx, esp
        self.mov(2, 2);
        self.call(146); // writev
        self.cmp_eax((VECTOR[0].len() + VECTOR[1].len()) as u32);
        self.jne("bad");
        self.put(&[0x83, 0xC4, 0x10]); // add esp, 16
    }

    /// cmp eax, imm32
    fn cmp_eax(&mut self, value: u32) {
        self.put(&[0x3D]);
        self.put(&value.to_le_bytes());
    }

    /// The code with its jumps and addresses filled in, to be loaded at `origin`.
    fn finish(mut self, origin: u32) -> Vec<u8> {
        let find = |labels: &[(&str, usize)], name: &str| labels.iter().find(|l| l.0 == name).expect("label").1;
        for (at, name) in &self.jumps {
            let distance = find(&self.labels, name) as i64 - (*at as i64 + 4);
            self.code[*at..*at + 4].copy_from_slice(&(distance as i32).to_le_bytes());
        }
        for (at, name) in &self.addresses {
            let address = origin + find(&self.labels, name) as u32;
            self.code[*at..*at + 4].copy_from_slice(&address.to_le_bytes());
        }
        self.code
    }
}

const HELLO: &str = "hello from 32 bit\n";
const EFAULT: &str = "kernel pointer refused\n";
const SLEPT: &str = "registers kept\n";
const BAD: &str = "NOT OK\n";
const STILL: &str = "NOT STOPPED\n";
const MEMORY: &str = "heap and mappings work\n";
const VECTOR: [&str; 2] = ["vectors ", "written\n"];
const STACK: &str = "stack segment taken back\n";
const STORAGE: &str = "thread storage kept\n";
/// What the program writes through GS.
const VALUE: u32 = 0x1122_3344;

fn code() -> Vec<u8> {
    let mut a = Asm::default();
    a.put(&[0x83, 0x3C, 0x24, 0x01]); // cmp dword [esp], 1 (argc)
    a.jne("modes");
    a.write("t_hello", HELLO.len() as u32);
    a.cmp_eax(HELLO.len() as u32);
    a.jne("bad");
    a.put(&[0x83, 0xFB, 0x01]); // cmp ebx, 1: a call keeps the registers
    a.jne("bad");
    // the kernel's memory, then memory beyond the program's 4 GiB: both -EFAULT
    for (address, length) in [(0x0010_0000, 16), (0xFFFF_FFF0, 64)] {
        a.mov(0, 4);
        a.mov(3, 1);
        a.mov(1, address);
        a.mov(2, length);
        a.put(&[0xCD, 0x80]);
        a.cmp_eax(-14i32 as u32);
        a.jne("bad");
    }
    a.write("t_efault", EFAULT.len() as u32);
    a.memory();
    a.put(&[0x83, 0xEC, 0x20]); // sub esp, 32: the descriptor and, at esp + 16, the thread's own storage
    a.thread_area(6, 0x51, -22); // a slot of the kernel
    a.thread_area(u32::MAX, 0x55, -22); // a code segment
    a.thread_area(u32::MAX, 0xD1, -22); // a 64 bit segment
    a.thread_area(u32::MAX, 0x51, 0); // data, 32 bit, limit in pages
    a.put(&[0x83, 0x3C, 0x24, 0x08]); // cmp dword [esp], 8: the entry handed out
    a.jne("bad");
    a.put(&[0x66, 0xB8, 0x43, 0x00, 0x8E, 0xE8]); // mov ax, 0x43; mov gs, ax
    a.put(&[0x65, 0xC7, 0x05, 0, 0, 0, 0]); // mov dword gs:[0], VALUE
    a.put(&VALUE.to_le_bytes());
    a.put(&[0x81, 0x7C, 0x24, 0x10]); // cmp dword [esp+16], VALUE
    a.put(&VALUE.to_le_bytes());
    a.jne("bad");
    // long enough to be preempted: registers and the stack must survive
    a.mov(6, 0x5A5A_1234); // esi
    a.mov(7, 0x0BAD_CAFE); // edi
    a.put(&[0x56]); // push esi
    a.mov(1, 0x0800_0000); // ecx
    a.label("spin");
    a.put(&[0x49]); // dec ecx
    a.jne("spin");
    a.put(&[0x5D]); // pop ebp
    a.put(&[0x39, 0xF5]); // cmp ebp, esi
    a.jne("bad");
    a.put(&[0x81, 0xFF]); // cmp edi, imm32
    a.put(&0x0BAD_CAFEu32.to_le_bytes());
    a.jne("bad");
    a.write("t_slept", SLEPT.len() as u32);
    a.put(&[0x65, 0x81, 0x3D, 0, 0, 0, 0]); // cmp dword gs:[0], VALUE
    a.put(&VALUE.to_le_bytes());
    a.jne("bad");
    a.write("t_storage", STORAGE.len() as u32);
    a.exit(7);

    a.label("modes");
    a.put(&[0x8B, 0x74, 0x24, 0x08]); // mov esi, [esp+8] (argv[1])
    a.put(&[0x8A, 0x06]); // mov al, [esi]
    a.put(&[0x3C, b'j']);
    a.je("jump");
    a.put(&[0x3C, b's']);
    a.je("syscall");
    a.put(&[0x3C, b'f']);
    a.je("fault");
    a.put(&[0x3C, b't']);
    a.je("tls");
    a.label("bad");
    a.write("t_bad", BAD.len() as u32);
    a.exit(1);
    a.label("tls");
    a.put(&[0x83, 0xEC, 0x20]); // sub esp, 32
    // an event device has records of 16 bytes here: without waiting, "nothing yet" and not "too small"
    a.address(&[0xBB], "t_event"); // mov ebx, the path
    a.mov(1, 0x800); // O_NONBLOCK
    a.call(5); // open
    a.put(&[0x89, 0xC3, 0x89, 0xE1]); // mov ebx, eax; mov ecx, esp
    a.mov(2, 16);
    a.call(3); // read
    a.cmp_eax(-11i32 as u32);
    a.jne("bad");
    // the program's segment as its stack segment, then made unusable: the kernel must not return with it
    a.descriptor(u32::MAX, 0x51, true, 0);
    a.put(&[0x66, 0xB8, 0x43, 0x00, 0x8E, 0xD0]); // mov ax, 0x43; mov ss, ax
    a.descriptor(u32::MAX, 0x59, true, 0); // read only
    a.write("t_stack", STACK.len() as u32);
    a.exit(3);
    a.label("jump"); // far jump to the 64 bit code segment
    a.address(&[0xEA], "still");
    a.put(&[0x33, 0x00]);
    a.label("syscall");
    a.put(&[0x0F, 0x05]);
    a.jump(&[0xE9], "still");
    a.label("fault");
    a.put(&[0xA1]); // mov eax, [0x100000]: the kernel
    a.put(&0x0010_0000u32.to_le_bytes());
    a.label("still");
    a.write("t_still", STILL.len() as u32);
    a.exit(2);

    for (label, text) in [
        ("t_hello", HELLO),
        ("t_efault", EFAULT),
        ("t_slept", SLEPT),
        ("t_bad", BAD),
        ("t_still", STILL),
        ("t_memory", MEMORY),
        ("t_storage", STORAGE),
        ("t_stack", STACK),
        ("t_event", "/dev/input/event0\0"),
        ("t_vector1", VECTOR[0]),
        ("t_vector2", VECTOR[1]),
    ] {
        a.label(label);
        a.put(text.as_bytes());
    }
    a.finish(BASE + HEADERS)
}

/// The whole file.
pub fn image() -> Vec<u8> {
    let code = code();
    let size = HEADERS + code.len() as u32;
    let mut f = b"\x7fELF\x01\x01\x01".to_vec();
    f.resize(16, 0);
    f.extend(2u16.to_le_bytes()); // ET_EXEC
    f.extend(3u16.to_le_bytes()); // EM_386
    for word in [1, BASE + HEADERS, 52, 0, 0] {
        f.extend(u32::to_le_bytes(word)); // version, entry, phoff, shoff, flags
    }
    for half in [52, 32, 1, 0, 0, 0] {
        f.extend(u16::to_le_bytes(half)); // ehsize, phentsize, phnum, no sections
    }
    for word in [1, 0, BASE, BASE, size, size, 5, 0x1000] {
        f.extend(u32::to_le_bytes(word)); // PT_LOAD: offset, vaddr, paddr, filesz, memsz, R+X, align
    }
    f.extend(code);
    f
}
