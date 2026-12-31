//! Loading the ELF program and the start-up stack.

use super::environ::{STACK_MAX, STRING, STRINGS};
use super::syscalls::random_bytes;
use super::*;
use crate::cpu::flags;

/// `execve` answers this one as a missing file.
pub(super) const NO_INTERPRETER: &str = "the program's interpreter (dynamic linker) was not found";

impl Process {
    /// Loads the segments of a position independent ELF64 program and returns
    /// its entry point. The file is untrusted.
    pub(super) fn load(
        &mut self,
        file: &[u8],
        fetch: &mut dyn FnMut(&str) -> Option<Vec<u8>>,
    ) -> Result<u64, &'static str> {
        const BAD: &str = "damaged ELF file";
        if file.starts_with(b"MZ") {
            return self.load_pe(file, &mut Some(fetch));
        }
        if file.starts_with(b"\x7fELF\x01") {
            return self.load_elf32(file, fetch);
        }
        let bytes = |at: u64, n: u64| -> Result<&[u8], &'static str> {
            let end = at.checked_add(n).ok_or(BAD)?;
            file.get(usize::try_from(at).map_err(|_| BAD)?..usize::try_from(end).map_err(|_| BAD)?).ok_or(BAD)
        };
        let number = |at: u64, n: u64| -> Result<u64, &'static str> {
            Ok(bytes(at, n)?.iter().rev().fold(0, |value, &b| value << 8 | b as u64))
        };
        if bytes(0, 6)? != b"\x7fELF\x02\x01" || number(18, 2)? != 0x3E {
            return Err("not a 64-bit x86 ELF program");
        }
        // the DerpOS mark (native.rs): a program with a newer ABI is refused, here for every way of starting it
        if let Some(abi) = super::native::mark(file) {
            super::native::accept(abi)?;
            self.native = true;
        }
        let fixed = match number(16, 2)? {
            3 => false,
            2 => true,
            _ => return Err("not an executable ELF program"),
        };
        if fixed {
            self.low = true;
        }
        let image = if fixed { 0 } else { IMAGE }; // where address 0 of the program lies
        let (headers, size, count) = (number(32, 8)?, number(54, 2)?, number(56, 2)?);
        let (mut dynamic, mut loaded, mut interpreter) = (None, false, None);
        for i in 0..count.min(64) {
            let h = headers.checked_add(i * size).filter(|&h| h < 1 << 32).ok_or(BAD)?;
            let (kind, flags) = (number(h, 4)?, number(h + 4, 4)?);
            let (offset, address) = (number(h + 8, 8)?, number(h + 16, 8)?);
            let (in_file, in_memory) = (number(h + 32, 8)?, number(h + 40, 8)?);
            match kind {
                3 if self.native => return Err("a DerpOS program must be linked statically"),
                3 => {
                    let name = bytes(offset, in_file.min(256))?;
                    let name = name.split(|&b| b == 0).next().unwrap_or(&[]);
                    interpreter = Some(String::from_utf8(name.to_vec()).map_err(|_| BAD)?);
                }
                2 => dynamic = Some((offset, in_file)),
                1 => {
                    if in_file > in_memory
                        || in_memory > END - BASE
                        || (!fixed && address.checked_add(in_memory).is_none_or(|e| e > INTERPRETER))
                    {
                        return Err(BAD);
                    }
                    if fixed && !(address >= LOW_START && address.checked_add(in_memory).is_some_and(|e| e <= LOW_END))
                    {
                        return Err("the program is linked outside the addresses of such programs (2 MiB to 1 GiB)");
                    }
                    let (write, execute) = (flags & 2 != 0, flags & 1 != 0);
                    let start = image + address;
                    let mut page = start & !(PAGE - 1);
                    while page < start + in_memory {
                        self.map(page, write, execute)?;
                        page += PAGE;
                    }
                    self.copy_in(start, bytes(offset, in_file)?, write, execute)?;
                    if (offset..offset + in_file).contains(&headers) {
                        self.aux[0] = start + (headers - offset); // the headers are part of this segment
                    }
                    loaded = true;
                }
                _ => {}
            }
        }
        if !loaded {
            return Err(BAD);
        }
        // R_X86_64_RELATIVE relocations (a fixed program has none to apply)
        if let Some((offset, length)) = dynamic.filter(|_| !fixed && interpreter.is_none()) {
            let (mut table, mut total) = (0, 0);
            for i in 0..(length / 16).min(256) {
                let at = offset.checked_add(i * 16).filter(|&a| a < 1 << 32).ok_or(BAD)?;
                match number(at, 8)? {
                    0 => break,
                    7 => table = number(at + 8, 8)?,
                    8 => total = number(at + 8, 8)?,
                    _ => {}
                }
            }
            if table > INTERPRETER || total > 1 << 28 {
                return Err(BAD);
            }
            // the table lies in a loaded segment: read it from memory
            for i in 0..total / 24 {
                let at = IMAGE + table + i * 24;
                match self.read_word(at + 8)? & 0xFFFF_FFFF {
                    0 => {}
                    8 => {
                        let target = IMAGE.checked_add(self.read_word(at)?).ok_or(BAD)?;
                        let value = IMAGE.wrapping_add(self.read_word(at + 16)?);
                        let byte_at = self.translate(target, false).filter(|_| target % 8 == 0).ok_or(BAD)?;
                        unsafe { *(byte_at as *mut u64) = value }
                    }
                    _ => return Err("unsupported relocation"),
                }
            }
        }
        let entry = image
            .checked_add(number(24, 8)?)
            .filter(|&e| e < MAPPINGS && (!fixed || (LOW_START..LOW_END).contains(&e)))
            .ok_or(BAD)?;
        self.aux[1..4].copy_from_slice(&[size, count, entry]);
        let Some(name) = interpreter else { return Ok(entry) };
        // a dynamically linked program: the interpreter (ld.so) relocates it and loads its libraries
        let base = IMAGE + INTERPRETER; // also for a program that lies low itself
        let name_only = name.rsplit('/').next().unwrap_or(&name);
        let file = fetch(&name).or_else(|| fetch(name_only)).ok_or(NO_INTERPRETER)?;
        self.aux[4] = base;
        self.map_interpreter(&file, base)
    }

    /// Maps a shared object (the dynamic linker) at `base`; returns its entry point.
    fn map_interpreter(&mut self, file: &[u8], base: u64) -> Result<u64, &'static str> {
        const BAD: &str = "damaged interpreter";
        // every number of the file may be anything: no offset is added without a check
        let bytes = |at: u64, n: u64| -> Result<&[u8], &'static str> {
            let end = at.checked_add(n).ok_or(BAD)?;
            file.get(usize::try_from(at).map_err(|_| BAD)?..usize::try_from(end).map_err(|_| BAD)?).ok_or(BAD)
        };
        let word = |at: u64, n: u64| -> Result<u64, &'static str> {
            Ok(bytes(at, n)?.iter().rev().fold(0, |v, &x| v << 8 | x as u64))
        };
        if file.get(..6) != Some(b"ELF") || word(18, 2)? != 0x3E || word(16, 2)? != 3 {
            return Err("the interpreter is not a 64-bit x86 shared object");
        }
        let (headers, size, count) = (word(32, 8)?, word(54, 2)?, word(56, 2)?);
        for i in 0..count.min(64) {
            let h = headers.checked_add(i * size).filter(|&h| h < 1 << 32).ok_or(BAD)?;
            if word(h, 4)? != 1 {
                continue;
            }
            let (flags, offset, address) = (word(h + 4, 4)?, word(h + 8, 8)?, word(h + 16, 8)?);
            let (in_file, in_memory) = (word(h + 32, 8)?, word(h + 40, 8)?);
            if in_file > in_memory || in_memory > 1 << 30 || address > 1 << 30 {
                return Err(BAD);
            }
            let (write, execute) = (flags & 2 != 0, flags & 1 != 0);
            let start = base + address;
            let mut page = start & !(PAGE - 1);
            while page < start + in_memory {
                self.map(page, write, execute)?;
                page += PAGE;
            }
            self.copy_in(start, bytes(offset, in_file)?, write, execute)?;
        }
        let entry = base.checked_add(word(24, 8)?).ok_or(BAD)?;
        if entry >= MAPPINGS {
            return Err(BAD);
        }
        Ok(entry)
    }

    /// A Windows program's stack with the command line exactly as given (`CreateProcess`).
    pub(super) fn windows_stack(&mut self, arguments: &[&str], line: &str) -> Result<u64, &'static str> {
        self.map_stack()?;
        self.command_line(arguments, line)
    }

    fn map_stack(&mut self) -> Result<(), &'static str> {
        let mut at = STACK_TOP - STACK_SIZE;
        while at < STACK_TOP {
            self.map(at, true, false)?;
            at += PAGE;
        }
        if self.windows {
            self.guard_stack();
        }
        Ok(())
    }

    /// The command line (GetCommandLineA), then the stack as a Win64 entry point expects it: a return address
    /// (none), 32 bytes of shadow space, and rsp + 8 aligned to 16.
    fn command_line(&mut self, arguments: &[&str], line: &str) -> Result<u64, &'static str> {
        let mut text = line.as_bytes().to_vec();
        text.truncate(1000);
        text.push(0);
        let top = (STACK_TOP - 16 - text.len() as u64) & !15;
        self.copy_in(top, &text, true, false)?;
        self.cmdline = top;
        self.set_arguments(arguments, &String::from_utf8_lossy(&text[..text.len() - 1]))?;
        let rsp = (top - 0x40) & !15;
        Ok(rsp - 8)
    }

    /// The stack as the Linux ABI expects it: argc, argv, null, envp null, auxv.
    pub(super) fn build_stack(&mut self, arguments: &[&str], env: &[Vec<u8>]) -> Result<u64, &'static str> {
        if self.compat_root != 0 {
            return self.compat_stack(arguments, env);
        }
        self.map_stack()?;
        let mut top = STACK_TOP;
        if self.windows {
            let mut line = String::new();
            for (i, argument) in arguments.iter().take(32).enumerate() {
                if i > 0 {
                    line.push(' ');
                }
                if argument.contains(' ') {
                    line.push('"');
                    line.push_str(argument);
                    line.push('"');
                } else {
                    line.push_str(argument);
                }
            }
            return self.command_line(arguments, &line);
        }
        // the stack may grow further down, up to the usual 8 MiB: nothing else is placed there
        self.map_limit = STACK_TOP - STACK_MAX - PAGE;
        let mut command = Vec::new();
        let mut pointers = Vec::new();
        for argument in arguments.iter().take(STRINGS) {
            let mut text: Vec<u8> = argument.bytes().take(STRING).collect();
            text.push(0);
            command.extend_from_slice(&text);
            top -= text.len() as u64;
            self.copy_in(top, &text, true, false)?;
            pointers.push(top);
        }
        self.command = command;
        let mut variables = Vec::new();
        for variable in env.iter().take(STRINGS) {
            let mut text = variable.clone();
            text.push(0);
            top -= text.len() as u64;
            self.copy_in(top, &text, true, false)?;
            variables.push(top);
        }
        top -= 8;
        self.copy_in(top, b"x86_64\0\0", true, false)?;
        let platform = top;
        let random = random_bytes::<16>();
        top -= 16;
        self.copy_in(top, &random, true, false)?;
        let mut words = alloc::vec![pointers.len() as u64];
        words.extend_from_slice(&pointers);
        words.push(0);
        words.extend_from_slice(&variables);
        words.extend_from_slice(&[0, 6, PAGE, 25, top, 23, 0]); // AT_PAGESZ, AT_RANDOM, AT_SECURE
        // AT_UID, AT_EUID, AT_GID, AT_EGID: root. Without them musl takes the program for a set-uid one.
        words.extend_from_slice(&[11, 0, 12, 0, 13, 0, 14, 0]);
        // AT_HWCAP, AT_HWCAP2, AT_PLATFORM, AT_MINSIGSTKSZ
        let room = super::archstate::signal_frame_size(crate::cpu::xsave_mask());
        words.extend_from_slice(&[16, flags::hwcap().into(), 26, flags::hwcap2().into(), 15, platform, 51, room]);
        if self.aux[0] != 0 {
            words.extend_from_slice(&[3, self.aux[0], 4, self.aux[1], 5, self.aux[2], 9, self.aux[3]]); // AT_PHDR, AT_PHENT, AT_PHNUM, AT_ENTRY
            words.extend_from_slice(&[7, self.aux[4]]); // AT_BASE: where the interpreter lies (0 if none)
        }
        words.extend_from_slice(&[0, 0]); // AT_NULL
        top = (top - words.len() as u64 * 8) & !15;
        let data: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        self.copy_in(top, &data, true, false)?;
        Ok(top)
    }
}
