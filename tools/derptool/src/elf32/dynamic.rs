//! `X86DYN.ELF` and `X86LD.SO`: a dynamically linked i386 program and its interpreter, built by hand as `X86.ELF` is.
//! The interpreter checks what the kernel tells it in the auxiliary vector, maps a file with `mmap2` as a dynamic
//! linker maps a library, and jumps to the program.

use super::Asm;

/// Where the kernel loads a position independent program and its interpreter.
const PROGRAM: u32 = 0x0800_0000;
const LINKER: u32 = 0xB000_0000;
const PT_LOAD: u32 = 1;
const PT_INTERP: u32 = 3;
const LINKED: &str = "x86ld: auxiliary vector and file mapping work\n";
const RUNS: &str = "x86dyn: the program runs\n";
const WRONG: &str = "NOT OK\n";
/// The name the program asks for; DerpOS takes the file of that name in the current folder if there is no such path.
const NAME: &[u8] = b"/lib/x86ld.so\0";

fn linker(headers: u32) -> Vec<u8> {
    let mut a = Asm::default();
    a.put(&[0x8B, 0x04, 0x24, 0x8D, 0x74, 0x84, 0x0C]); // mov eax, [esp]; lea esi, [esp+eax*4+12] (auxv)
    a.put(&[0x31, 0xFF]); // xor edi, edi: what was found
    a.label("next");
    a.put(&[0x8B, 0x06, 0x8B, 0x56, 0x04, 0x83, 0xC6, 0x08]); // mov eax, [esi]; mov edx, [esi+4]; add esi, 8
    a.put(&[0x85, 0xC0]); // test eax, eax
    a.je("done");
    a.put(&[0x83, 0xF8, 0x07]); // AT_BASE
    a.jne("entry");
    a.put(&[0x81, 0xFA]); // cmp edx, imm32
    a.put(&LINKER.to_le_bytes());
    a.jne("bad");
    a.put(&[0x83, 0xCF, 0x01]); // or edi, 1
    a.label("entry");
    a.put(&[0x83, 0xF8, 0x09]); // AT_ENTRY
    a.jne("headers");
    a.put(&[0x89, 0xD3, 0x83, 0xCF, 0x02]); // mov ebx, edx; or edi, 2
    a.label("headers");
    a.put(&[0x83, 0xF8, 0x03]); // AT_PHDR: the program's first header asks for the interpreter
    a.jne("next");
    a.put(&[0x83, 0x3A, PT_INTERP as u8]); // cmp dword [edx], PT_INTERP
    a.jne("bad");
    a.put(&[0x83, 0xCF, 0x04]); // or edi, 4
    a.jump(&[0xE9], "next");
    a.label("done");
    a.put(&[0x83, 0xFF, 0x07]); // cmp edi, 7
    a.jne("bad");
    a.put(&[0x53]); // push ebx: the program's entry
    a.address(&[0xBB], "t_file");
    a.mov(1, 0);
    a.call(5); // open
    a.put(&[0x89, 0xC7]); // mov edi, eax
    for (register, value) in [(3, 0), (1, 4096), (2, 1), (6, 2), (5, 0)] {
        a.mov(register, value); // address, length, PROT_READ, MAP_PRIVATE, offset
    }
    a.call(192); // mmap2
    a.put(&[0x81, 0x38, 0x7F, b'E', b'L', b'F']); // cmp dword [eax], the ELF magic
    a.jne("bad");
    a.write("t_linked", LINKED.len() as u32);
    a.put(&[0x58, 0xFF, 0xE0]); // pop eax; jmp eax
    a.label("bad");
    a.write("t_bad", WRONG.len() as u32);
    a.exit(1);
    for (label, text) in [("t_file", "x86dyn.elf\0"), ("t_linked", LINKED), ("t_bad", WRONG)] {
        a.label(label);
        a.put(text.as_bytes());
    }
    a.finish(LINKER + headers)
}

fn program(headers: u32) -> Vec<u8> {
    let mut a = Asm::default();
    a.write("t_runs", RUNS.len() as u32);
    a.exit(7);
    a.label("t_runs");
    a.put(RUNS.as_bytes());
    a.finish(PROGRAM + headers)
}

/// A position independent ELF32 file: the code follows the headers, `name` (an interpreter's) follows the code.
fn file(code: impl Fn(u32) -> Vec<u8>, name: Option<&[u8]>) -> Vec<u8> {
    let count = 1 + name.is_some() as u32;
    let headers = 52 + 32 * count;
    let code = code(headers);
    let name_at = headers + code.len() as u32;
    let size = name_at + name.map_or(0, |n| n.len() as u32);
    let mut f = b"\x7fELF\x01\x01\x01".to_vec();
    f.resize(16, 0);
    f.extend(3u16.to_le_bytes()); // ET_DYN
    f.extend(3u16.to_le_bytes()); // EM_386
    for word in [1, headers, 52, 0, 0] {
        f.extend(u32::to_le_bytes(word)); // version, entry, phoff, shoff, flags
    }
    for half in [52, 32, count as u16, 0, 0, 0] {
        f.extend(u16::to_le_bytes(half)); // ehsize, phentsize, phnum, no sections
    }
    if let Some(name) = name {
        let length = name.len() as u32;
        for word in [PT_INTERP, name_at, name_at, name_at, length, length, 4, 1] {
            f.extend(u32::to_le_bytes(word));
        }
    }
    for word in [PT_LOAD, 0, 0, 0, size, size, 5, 0x1000] {
        f.extend(u32::to_le_bytes(word)); // offset, vaddr, paddr, filesz, memsz, R+X, align
    }
    f.extend(code);
    f.extend(name.unwrap_or_default());
    f
}

pub fn images() -> (Vec<u8>, Vec<u8>) {
    (file(program, Some(NAME)), file(linker, None))
}
