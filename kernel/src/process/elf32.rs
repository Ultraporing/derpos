//! 32 bit Linux programs (static i386 ELF): their two views of the memory, the loader and the start-up stack.
//!
//! The program sees its memory at 0..4 GiB; the kernel reaches the same page directories at `BASE + address`, so
//! everything that reads and writes a program's memory works for them unchanged.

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

    /// Loads a static i386 program and returns its entry point as the program sees it. The file is untrusted.
    pub(super) fn load_elf32(&mut self, file: &[u8]) -> Result<u64, &'static str> {
        const BAD: &str = "damaged ELF file";
        let number = |at: u64, n: u64| -> Result<u64, &'static str> {
            let bytes = usize::try_from(at).ok().and_then(|at| file.get(at..at.checked_add(n as usize)?));
            Ok(bytes.ok_or(BAD)?.iter().rev().fold(0, |value, &b| value << 8 | b as u64))
        };
        if file.get(..6) != Some(b"\x7fELF\x01\x01") || number(16, 2)? != 2 || number(18, 2)? != 3 {
            return Err("not a static 32-bit x86 ELF program");
        }
        self.prepare_compat()?;
        let (headers, size, count) = (number(28, 4)?, number(42, 2)?, number(44, 2)?);
        let (mut loaded, mut end, mut headers_at) = (false, 0, 0);
        for i in 0..count.min(32) {
            let h = headers + i * size; // 32 bit plus 16 bit times 32: no overflow
            if number(h, 4)? != 1 {
                continue;
            }
            let (offset, address, flags) = (number(h + 4, 4)?, number(h + 8, 4)?, number(h + 24, 4)?);
            let (in_file, in_memory) = (number(h + 16, 4)?, number(h + 20, 4)?);
            if in_file > in_memory || in_memory > 1 << 26 {
                return Err(BAD);
            }
            if address < IMAGE32_FIRST || address + in_memory > IMAGE32_END {
                return Err("the program is linked outside the addresses of a 32-bit program");
            }
            let (write, execute) = (flags & 2 != 0, flags & 1 != 0);
            let start = BASE + address;
            let mut page = start & !(PAGE - 1);
            while page < start + in_memory {
                self.map(page, write, execute)?;
                page += PAGE;
            }
            let data = file.get(offset as usize..(offset + in_file) as usize).ok_or(BAD)?;
            self.copy_in(start, data, write, execute)?;
            if (offset..offset + in_file).contains(&headers) {
                headers_at = address + (headers - offset); // the headers are part of this segment
            }
            end = end.max(address + in_memory);
            loaded = true;
        }
        let entry = number(24, 4)?;
        if !loaded || !(IMAGE32_FIRST..IMAGE32_END).contains(&entry) {
            return Err(BAD);
        }
        // the heap follows the program; mappings come after it, up to the stack
        let heap = end.next_multiple_of(PAGE);
        let stack = STACK_TOP32 - STACK_SIZE - PAGE;
        (self.brk, self.brk_limit) = (BASE + heap, BASE + (heap + HEAP_LIMIT32).min(stack));
        self.next_mapping = BASE + MAPPINGS32.max(heap + HEAP_LIMIT32);
        self.map_limit = BASE + stack;
        self.aux[..3].copy_from_slice(&[headers_at, count, entry]); // AT_PHDR, AT_PHNUM, AT_ENTRY
        Ok(entry)
    }

    /// The stack as the i386 ABI expects it: argc, argv, null, envp null, auxv. Returns the user's stack pointer.
    pub(super) fn compat_stack(&mut self, arguments: &[&str]) -> Result<u64, &'static str> {
        let mut at = STACK_TOP32 - STACK_SIZE;
        while at < STACK_TOP32 {
            self.map(BASE + at, true, false)?;
            at += PAGE;
        }
        let mut top = STACK_TOP32;
        let mut words = alloc::vec![0u32];
        for argument in arguments.iter().take(32) {
            let mut text: Vec<u8> = argument.bytes().take(256).collect();
            text.push(0);
            top -= text.len() as u64;
            self.copy_in(BASE + top, &text, true, false)?;
            words.push(top as u32);
        }
        words[0] = words.len() as u32 - 1;
        top -= 16;
        self.copy_in(BASE + top, &super::syscalls::random_bytes::<16>(), true, false)?;
        let [headers, count, entry, ..] = self.aux.map(|v| v as u32);
        // argv and envp end; AT_PHDR, AT_PHENT, AT_PHNUM, AT_ENTRY, AT_PAGESZ, AT_RANDOM, AT_NULL
        words.extend_from_slice(&[0, 0, 3, headers, 4, 32, 5, count, 9, entry, 6, PAGE as u32, 25, top as u32, 0, 0]);
        top = (top - words.len() as u64 * 4) & !15;
        let data: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        self.copy_in(BASE + top, &data, true, false)?;
        Ok(top)
    }
}
