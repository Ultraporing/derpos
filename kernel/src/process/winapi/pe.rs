//! Loading PE images and filling imports.

use super::*;

impl Process {
    /// Loads the program's PE32+ image; returns the entry point.
    pub(in crate::process) fn load_pe(&mut self, file: &[u8], fetch: &mut Fetch<'_>) -> Result<u64, &'static str> {
        self.map_image(file, IMAGE, true, 0, fetch).map(|(entry, _)| entry)
    }

    /// Maps a PE32+ image at `image` (the program, or a DLL), relocates it and fills its imports.
    /// Returns the entry point and the size.
    pub(super) fn map_image(
        &mut self,
        file: &[u8],
        image: u64,
        main: bool,
        depth: u32,
        fetch: &mut Fetch<'_>,
    ) -> Result<(u64, u64), &'static str> {
        const BAD: &str = "damaged PE file";
        let bytes = |at: u64, n: u64| -> Result<&[u8], &'static str> {
            let end = at.checked_add(n).ok_or(BAD)?;
            file.get(usize::try_from(at).map_err(|_| BAD)?..usize::try_from(end).map_err(|_| BAD)?).ok_or(BAD)
        };
        let number = |at: u64, n: u64| -> Result<u64, &'static str> {
            Ok(bytes(at, n)?.iter().rev().fold(0, |value, &b| value << 8 | b as u64))
        };
        let pe = number(0x3C, 4)?;
        // an MZ file without a PE header is a DOS program (DOS extender games too)
        if bytes(pe, 4).ok() != Some(&b"PE\0\0"[..]) {
            return Err("a DOS program, which DerpOS cannot run yet (or a damaged file)");
        }
        if number(pe + 4, 2)? != 0x8664 {
            return Err("not a 64-bit x86 Windows program");
        }
        let (sections, optional_size, optional) = (number(pe + 6, 2)?, number(pe + 20, 2)?, pe + 24);
        if number(optional, 2)? != 0x20B {
            return Err("not a PE32+ program");
        }
        let entry = number(optional + 16, 4)?;
        let image_base = number(optional + 24, 8)?;
        let (size, headers) = (number(optional + 56, 4)?, number(optional + 60, 4)?);
        let (imports, relocations, relocation_size) =
            (number(optional + 120, 4)?, number(optional + 152, 4)?, number(optional + 156, 4)?);
        let tls = number(optional + 184, 4)?;
        if size == 0 || size > 1 << 26 || headers > size || entry >= size || sections > 96 {
            return Err(BAD);
        }
        // the headers, then the sections
        self.copy_in(image, bytes(0, headers.min(file.len() as u64))?, false, false)?;
        for i in 0..sections {
            let s = optional + optional_size + i * 40;
            let (virtual_size, rva, raw_size, raw) =
                (number(s + 8, 4)?, number(s + 12, 4)?, number(s + 16, 4)?, number(s + 20, 4)?);
            let flags = number(s + 36, 4)?;
            let length = virtual_size.max(raw_size);
            if rva.checked_add(length).is_none_or(|e| e > size) {
                return Err(BAD);
            }
            let (write, execute) = (flags & 0x8000_0000 != 0, flags & 0x2000_0000 != 0);
            let mut page = (image + rva) & !(PAGE - 1);
            while page < image + rva + length {
                self.map(page, write, execute)?;
                page += PAGE;
            }
            if raw_size > 0 {
                self.copy_in(image + rva, bytes(raw, raw_size.min(virtual_size.max(1)))?, write, execute)?;
            }
        }
        // base relocations: the image does not lie where it was linked to
        let delta = image.wrapping_sub(image_base);
        let mut at = 0;
        while relocations != 0 && at + 8 <= relocation_size {
            let (page, block) = (
                self.read_dword(image + relocations + at)? as u64,
                self.read_dword(image + relocations + at + 4)? as u64,
            );
            if block < 8 || at + block > relocation_size {
                return Err(BAD);
            }
            for j in 0..(block - 8) / 2 {
                let entry = self.read_word16(image + relocations + at + 8 + j * 2)?;
                match entry >> 12 {
                    0 => {}
                    10 => {
                        let target = image + page + (entry as u64 & 0xFFF);
                        let value = self.read_qword(target)?.wrapping_add(delta);
                        self.write_qword(target, value)?;
                    }
                    _ => return Err("unsupported relocation in the Windows program"),
                }
            }
            at += block;
        }
        // imports: every function gets a stub
        let mut descriptor = imports;
        while imports != 0 {
            let (lookup, name, table) = (
                self.read_dword(image + descriptor)? as u64,
                self.read_dword(image + descriptor + 12)?,
                self.read_dword(image + descriptor + 16)? as u64,
            );
            if name == 0 && table == 0 {
                break;
            }
            let dll = self.c_string(image + name as u64)?;
            let mut index = 0;
            loop {
                let thunk = if lookup != 0 { lookup } else { table };
                let value = self.read_qword(image + thunk + index * 8)?;
                if value == 0 {
                    break;
                }
                let function = if value >> 63 != 0 {
                    alloc::format!("ordinal {}", value & 0xFFFF)
                } else {
                    let mut text = Vec::new();
                    for k in 0..256 {
                        match self.read_byte(image + (value & 0x7FFF_FFFF) + 2 + k)? {
                            0 => break,
                            b => text.push(b),
                        }
                    }
                    String::from_utf8_lossy(&text).into_owned()
                };
                let found = self.resolve_import(&dll, &function, depth, fetch);
                let stub = match found {
                    Some(address) => address,
                    None => self.stub_for(&function)?,
                };
                self.write_qword(image + table + index * 8, stub)?;
                index += 1;
            }
            descriptor += 20;
        }
        if !main {
            return Ok((image.checked_add(entry).filter(|&e| e < MAPPINGS).ok_or(BAD)?, size));
        }
        // the thread environment block (GS points to it), the process block and thread local storage
        for page in 0..4 {
            self.map(WIN_AREA + page * PAGE, true, false)?;
        }
        self.write_qword(WIN_AREA + 0x08, STACK_TOP)?;
        self.write_qword(WIN_AREA + 0x10, STACK_TOP - STACK_SIZE)?;
        self.write_qword(WIN_AREA + 0x30, WIN_AREA)?; // the block itself
        self.write_qword(WIN_AREA + 0x40, self.id as u64)?;
        self.write_qword(WIN_AREA + 0x48, self.id as u64)?;
        self.write_qword(WIN_AREA + 0x58, TLS_ARRAY)?;
        self.write_qword(WIN_AREA + 0x60, WIN_AREA + 0x1000)?;
        self.write_qword(WIN_AREA + 0x1000 + 0x10, image)?; // the PEB: where the image lies
        // the process parameters: the C runtime reads their flags (all zero)
        self.write_qword(WIN_AREA + 0x1000 + 0x20, WIN_AREA + 0x1800)?;
        if tls != 0 {
            // IMAGE_TLS_DIRECTORY64 (its addresses are relocated already): raw data start and end, index, callbacks, zero fill
            let (start, end, zero) = (
                self.read_qword(image + tls)?,
                self.read_qword(image + tls + 8)?,
                self.read_dword(image + tls + 32)? as u64,
            );
            let length =
                end.checked_sub(start).and_then(|n| n.checked_add(zero)).filter(|&n| n <= TLS_LIMIT).ok_or(BAD)?;
            let mut at = TLS_BLOCK;
            while at < TLS_BLOCK + length {
                self.map(at, true, false)?;
                at += PAGE;
            }
            let mut data = alloc::vec![0u8; (end - start) as usize];
            for (i, byte) in data.iter_mut().enumerate() {
                *byte = self.read_byte(start + i as u64)?;
            }
            self.copy_in(TLS_BLOCK, &data, true, false)?;
            self.write_qword(TLS_ARRAY, TLS_BLOCK)?;
            self.winx.tls_size = length;
            self.winx.tls_data = data;
        }
        self.windows = true;
        self.gs_base = WIN_AREA;
        let entry = image.checked_add(entry).filter(|&e| e < MAPPINGS).ok_or(BAD)?;
        // DLLs that came with the program run their DllMain first: a stub calls them, then jumps to the real entry
        let init = core::mem::take(&mut self.winx.init);
        if init.is_empty() {
            return Ok((entry, size));
        }
        self.write_qword(DLL_TABLE - 8, entry)?;
        for (i, (main, module)) in init.iter().take(100).enumerate() {
            self.write_qword(DLL_TABLE + i as u64 * 16, *main)?;
            self.write_qword(DLL_TABLE + i as u64 * 16 + 8, *module)?;
        }
        Ok((self.stub_for("$dll_init")?, size))
    }

    /// A NUL terminated string of the program's memory.
    pub(super) fn c_string(&mut self, address: u64) -> Result<String, &'static str> {
        let mut text = Vec::new();
        for k in 0..260 {
            match self.read_byte(address + k)? {
                0 => break,
                b => text.push(b),
            }
        }
        Ok(String::from_utf8_lossy(&text).into_owned())
    }

    /// The name of a module without folder and extension, in lower case.
    pub(super) fn module_stem(name: &str) -> String {
        let name = name.rsplit(['/', '\\']).next().unwrap_or(name).to_ascii_lowercase();
        String::from(name.strip_suffix(".dll").unwrap_or(&name))
    }

    /// Where an import of `function` from the module `dll` points if the module is a file, else None.
    fn resolve_import(&mut self, dll: &str, function: &str, depth: u32, fetch: &mut Fetch<'_>) -> Option<u64> {
        if function.starts_with("ordinal ") {
            return None;
        }
        let base = self.load_library(dll, depth, fetch)?;
        let module = self.winx.dlls.iter().find(|d| d.base == base)?;
        module.exports.iter().find(|(n, _)| n == function).map(|(_, a)| *a)
    }

    /// The C runtime's view of the command line: argc, argv and the wide command line, in the scratch page.
    pub(in crate::process) fn set_arguments(&mut self, arguments: &[&str], line: &str) -> Result<(), &'static str> {
        let mut strings = Vec::new();
        let mut pointers = Vec::new();
        for argument in arguments.iter().take(32) {
            pointers.push(SCRATCH + 0x200 + strings.len() as u64);
            strings.extend_from_slice(argument.as_bytes());
            strings.push(0);
            if strings.len() > 0x500 {
                break;
            }
        }
        pointers.push(0);
        self.copy_in(SCRATCH, &((pointers.len() as u32 - 1).to_le_bytes()), true, false)?;
        self.write_qword(SCRATCH + 8, SCRATCH + 0x100)?;
        let table: Vec<u8> = pointers.iter().flat_map(|p| p.to_le_bytes()).collect();
        self.copy_in(SCRATCH + 0x100, &table[..table.len().min(0x100)], true, false)?;
        self.copy_in(SCRATCH + 0x200, &strings[..strings.len().min(0x5F0)], true, false)?;
        let mut wide: Vec<u8> = line.encode_utf16().take(1000).flat_map(|u| u.to_le_bytes()).collect();
        wide.extend_from_slice(&[0, 0]);
        self.copy_in(SCRATCH + 0x800, &wide, true, false)
    }

    /// The address of the stub for a function, made on first use.
    pub(super) fn stub_for(&mut self, name: &str) -> Result<u64, &'static str> {
        if let Some((_, address)) = self.winx.stubs.iter().find(|(n, _)| n == name) {
            return Ok(*address);
        }
        if name == "$dll_init" {
            // push rbx; push rsi; sub rsp, 40; mov rbx, TABLE; loop: call DllMain(module, 1, 0) for each; then jmp [entry]
            let mut code = Vec::new();
            code.extend_from_slice(&[0x53, 0x56, 0x48, 0x83, 0xEC, 0x28, 0x48, 0xBB]);
            code.extend_from_slice(&DLL_TABLE.to_le_bytes());
            code.extend_from_slice(&[
                0x48, 0x8B, 0x03, 0x48, 0x85, 0xC0, 0x74, 0x14, 0x48, 0x8B, 0x4B, 0x08, 0xBA, 1, 0, 0, 0,
            ]);
            code.extend_from_slice(&[0x45, 0x31, 0xC0, 0xFF, 0xD0, 0x48, 0x83, 0xC3, 0x10, 0xEB, 0xE4]);
            code.extend_from_slice(&[0x48, 0x83, 0xC4, 0x28, 0x5E, 0x5B, 0x48, 0xB8]);
            code.extend_from_slice(&(DLL_TABLE - 8).to_le_bytes());
            code.extend_from_slice(&[0xFF, 0x20]);
            let address = IMAGE + NATIVE + self.winx.natives * 128;
            self.winx.natives += 1;
            self.copy_in(address, &code, false, true)?;
            self.winx.stubs.push((String::from(name), address));
            return Ok(address);
        }
        let address = if NATIVE_NAMES.contains(&name) {
            let code = native_code(name);
            let address = IMAGE + NATIVE + self.winx.natives * 128;
            self.winx.natives += 1;
            self.copy_in(address, code, false, true)?;
            address
        } else {
            // stubs that run after a function of the program returned: its result is in rax, the call gets it in r10
            let thread_return = name == "$thread_return" || name == "$chain_next";
            let named = match name {
                "$thread_return" => "ExitThread",
                "$chain_next" => "ChainNext",
                other => other,
            };
            let id = match API.iter().position(|k| *k == named && !k.is_empty()) {
                Some(n) => n as u64,
                None => {
                    self.win_names.push(String::from(name));
                    UNKNOWN + self.win_names.len() as u64 - 1
                }
            };
            if self.winx.slots >= SLOTS {
                return Err("too many imports");
            }
            let address = IMAGE + STUBS + self.winx.slots * 16;
            self.winx.slots += 1;
            // mov r10, rcx; mov eax, id; syscall; ret
            let mut code = [0xCC; 16];
            // the thread function's result is in rax; ExitThread's argument is in r10
            code[..3].copy_from_slice(if thread_return { &[0x49, 0x89, 0xC2] } else { &[0x49, 0x89, 0xCA] });
            code[3] = 0xB8;
            code[4..8].copy_from_slice(&(id as u32).to_le_bytes());
            code[8..11].copy_from_slice(&[0x0F, 0x05, 0xC3]);
            self.copy_in(address, &code, false, true)?;
            address
        };
        self.winx.stubs.push((String::from(name), address));
        Ok(address)
    }
}
