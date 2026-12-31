//! 32 bit Linux programs (i386 ELF): their two views of the memory, the loader and the start-up stack.
//!
//! The program sees its memory at 0..4 GiB; the kernel reaches the same page directories at `BASE + address`, so
//! everything that reads and writes a program's memory works for them unchanged.

use super::environ::{STRING, STRINGS};
use super::*;

/// What a 32 bit program can address.
pub(super) const WINDOW32: u64 = 4 << 30;
/// Where its segments may lie (user addresses); the stack is above.
const IMAGE32_FIRST: u64 = 0x1_0000;
const IMAGE32_END: u64 = 0xB000_0000;
const STACK_TOP32: u64 = 0xC000_0000;
/// How far the heap may grow, and from where mappings are placed.
const HEAP_LIMIT32: u64 = 256 << 20;
const MAPPINGS32: u64 = 0x4000_0000;
/// Where a position independent program is loaded, and where its interpreter (the dynamic linker) goes.
const PIE32_BASE: u64 = 0x0800_0000;
const INTERPRETER32: u64 = 0xB000_0000;
const INTERPRETER32_END: u64 = 0xB800_0000;

struct Image32 {
    entry: u64,
    end: u64,
    headers: u64,
    count: u64,
    interpreter: Option<String>,
}

/// A little endian number of `n` bytes at `at` of a file.
fn number(file: &[u8], at: u64, n: u64) -> Result<u64, &'static str> {
    let bytes = usize::try_from(at).ok().and_then(|at| file.get(at..at.checked_add(n as usize)?));
    Ok(bytes.ok_or("damaged ELF file")?.iter().rev().fold(0, |value, &b| value << 8 | b as u64))
}

impl Process {
    /// The page tables of both views: four page directories in the kernel's window and in the program's own.
    pub(super) fn prepare_compat(&mut self) -> Result<(), &'static str> {
        let window = self.page()?;
        let low = self.page()?;
        let user = self.page()?;
        for i in 0..4 {
            let directory = self.page()? | PRESENT | WRITABLE | USER;
            // SAFETY: tables of this process, not active anywhere yet
            unsafe {
                *phys::ptr::<u64>(window).add(i) = directory;
                *phys::ptr::<u64>(low).add(i) = directory;
            }
        }
        // SAFETY: as above; the last slot holds the kernel's entry pages, which only the kernel can touch
        unsafe {
            *phys::ptr::<u64>(self.root).add((BASE >> 39 & 511) as usize) = window | PRESENT | WRITABLE | USER;
            *phys::ptr::<u64>(user) = low | PRESENT | WRITABLE | USER;
            *phys::ptr::<u64>(user).add(511) = *phys::ptr::<u64>(self.root).add(511);
        }
        self.compat_root = user;
        Ok(())
    }

    /// Loads an i386 program (static, static-pie or dynamically linked) and returns where it starts: the entry of the
    /// program, or of its interpreter, which `fetch` reads from the volume. Both files are untrusted.
    pub(super) fn load_elf32(
        &mut self,
        file: &[u8],
        fetch: &mut dyn FnMut(&str) -> Option<Vec<u8>>,
    ) -> Result<u64, &'static str> {
        if file.get(..6) != Some(b"\x7fELF\x01\x01") || number(file, 18, 2)? != 3 {
            return Err("not a 32-bit x86 ELF program");
        }
        let base = match number(file, 16, 2)? {
            2 => 0,
            3 => PIE32_BASE,
            _ => return Err("not an executable ELF program"),
        };
        self.prepare_compat()?;
        let program = self.map_image32(file, base, IMAGE32_END)?;
        let mut start = program.entry;
        let mut top = STACK_TOP32 - STACK_SIZE - PAGE;
        if let Some(name) = program.interpreter {
            // the dynamic linker relocates the program and loads its libraries
            let name_only = name.rsplit('/').next().unwrap_or(&name);
            let linker = fetch(&name).or_else(|| fetch(name_only)).ok_or(super::loader::NO_INTERPRETER)?;
            if linker.get(..6) != Some(b"\x7fELF\x01\x01")
                || number(&linker, 16, 2)? != 3
                || number(&linker, 18, 2)? != 3
            {
                return Err("the interpreter is not a 32-bit x86 shared object");
            }
            start = self.map_image32(&linker, INTERPRETER32, INTERPRETER32_END)?.entry;
            self.aux[4] = INTERPRETER32;
            top = INTERPRETER32; // mappings stay below it
        }
        // the heap follows the program; mappings come after it, up to the stack or the interpreter
        let heap = program.end.next_multiple_of(PAGE);
        (self.brk, self.brk_limit) = (BASE + heap, BASE + (heap + HEAP_LIMIT32).min(top).max(heap));
        self.next_mapping = BASE + MAPPINGS32.max(heap + HEAP_LIMIT32);
        self.map_limit = BASE + top;
        // AT_PHDR, AT_PHENT, AT_PHNUM, AT_ENTRY
        self.aux[..4].copy_from_slice(&[program.headers, 32, program.count, program.entry]);
        Ok(start)
    }

    /// Maps the loadable segments of an i386 ELF file with its address 0 at `base`, all of them below `limit`.
    fn map_image32(&mut self, file: &[u8], base: u64, limit: u64) -> Result<Image32, &'static str> {
        const BAD: &str = "damaged ELF file";
        let (headers, size, count) = (number(file, 28, 4)?, number(file, 42, 2)?, number(file, 44, 2)?);
        let (mut loaded, mut end, mut headers_at, mut interpreter) = (false, 0, 0, None);
        for i in 0..count.min(32) {
            let h = headers + i * size; // 32 bit plus 16 bit times 32: no overflow
            let kind = number(file, h, 4)?;
            if kind != 1 && kind != 3 {
                continue;
            }
            let (offset, in_file) = (number(file, h + 4, 4)?, number(file, h + 16, 4)?);
            let data = file.get(offset as usize..(offset + in_file) as usize).ok_or(BAD)?;
            if kind == 3 {
                let name = data[..data.len().min(256)].split(|&b| b == 0).next().unwrap_or(&[]);
                interpreter = Some(String::from_utf8(name.to_vec()).map_err(|_| BAD)?);
                continue;
            }
            let (address, flags) = (base + number(file, h + 8, 4)?, number(file, h + 24, 4)?);
            let in_memory = number(file, h + 20, 4)?;
            if in_file > in_memory || in_memory > WINDOW32 {
                return Err(BAD);
            }
            if address < IMAGE32_FIRST || address + in_memory > limit {
                return Err("the program is linked outside the addresses of a 32-bit program");
            }
            let (write, execute) = (flags & 2 != 0, flags & 1 != 0);
            let start = BASE + address;
            let mut page = start & !(PAGE - 1);
            while page < start + in_memory {
                self.map(page, write, execute)?;
                page += PAGE;
            }
            self.copy_in(start, data, write, execute)?;
            if (offset..offset + in_file).contains(&headers) {
                headers_at = address + (headers - offset); // the headers are part of this segment
            }
            end = end.max(address + in_memory);
            loaded = true;
        }
        let entry = base + number(file, 24, 4)?;
        if !loaded || !(IMAGE32_FIRST..limit).contains(&entry) {
            return Err(BAD);
        }
        Ok(Image32 { entry, end, headers: headers_at, count, interpreter })
    }

    /// The stack as the i386 ABI expects it: argc, argv, null, envp, null, auxv. Returns the user's stack pointer.
    pub(super) fn compat_stack(&mut self, arguments: &[&str], env: &[Vec<u8>]) -> Result<u64, &'static str> {
        let mut at = STACK_TOP32 - STACK_SIZE;
        while at < STACK_TOP32 {
            self.map(BASE + at, true, false)?;
            at += PAGE;
        }
        let mut top = STACK_TOP32;
        let mut words = alloc::vec![0u32];
        // half the stack is the most the strings and their pointers may take; what is beyond that is left out
        let floor = STACK_TOP32 - STACK_SIZE / 2;
        // for /proc/<pid>/cmdline: each ended by NUL
        self.command = arguments.iter().take(STRINGS).flat_map(|a| a.bytes().take(STRING).chain([0])).collect();
        let arguments = arguments.iter().take(STRINGS).map(|a| a.as_bytes());
        let mut strings = |list: &mut dyn Iterator<Item = &[u8]>, words: &mut Vec<u32>| -> Result<(), &'static str> {
            for string in list {
                let mut text: Vec<u8> = string.iter().copied().take(STRING).collect();
                text.push(0);
                if top - (text.len() as u64) < floor {
                    break;
                }
                top -= text.len() as u64;
                self.copy_in(BASE + top, &text, true, false)?;
                words.push(top as u32);
            }
            Ok(())
        };
        strings(&mut arguments.into_iter(), &mut words)?;
        words[0] = words.len() as u32 - 1;
        words.push(0);
        strings(&mut env.iter().take(STRINGS).map(Vec::as_slice), &mut words)?;
        top -= 8;
        self.copy_in(BASE + top, b"i686\0\0\0\0", true, false)?;
        let platform = top as u32;
        top -= 16;
        self.copy_in(BASE + top, &super::syscalls::random_bytes::<16>(), true, false)?;
        let [headers, _, count, entry, linker] = self.aux.map(|v| v as u32);
        // envp ends; AT_PHDR, AT_PHENT, AT_PHNUM, AT_ENTRY, AT_BASE, AT_PAGESZ, AT_RANDOM, AT_SECURE, AT_NULL
        words.extend_from_slice(&[0, 3, headers, 4, 32, 5, count, 9, entry, 7, linker]);
        words.extend_from_slice(&[16, crate::cpu::flags::hwcap(), 15, platform]); // AT_HWCAP, AT_PLATFORM
        words.extend_from_slice(&[11, 0, 12, 0, 13, 0, 14, 0]); // the ids, all root (musl asks)
        words.extend_from_slice(&[6, PAGE as u32, 25, top as u32, 23, 0, 0, 0]);
        top = (top - words.len() as u64 * 4) & !15;
        let data: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        self.copy_in(BASE + top, &data, true, false)?;
        Ok(top)
    }
}
