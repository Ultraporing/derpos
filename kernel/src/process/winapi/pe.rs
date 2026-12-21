//! Loading PE images and filling imports.

use super::*;

impl Process {
    /// Loads the program's PE32+ image; returns the entry point.
    pub(in crate::process) fn load_pe(&mut self, file: &[u8], fetch: &mut Fetch<'_>) -> Result<u64, &'static str> {
        self.map_image(file, IMAGE, None, 0, fetch).map(|(entry, _)| entry)
    }

    /// Maps a PE32+ image at `image` (the program, or the DLL `module`), relocates it and fills its imports.
    /// Returns the entry point and the size.
    pub(super) fn map_image(
        &mut self,
        file: &[u8],
        image: u64,
        module: Option<Dll>,
        depth: u32,
        fetch: &mut Fetch<'_>,
    ) -> Result<(u64, u64), &'static str> {
        const BAD: &str = "damaged PE file";
        let header = pecheck::parse(file)?;
        let pecheck::Header { entry, image_base, size, imports, relocations, relocation_size, tls, .. } = header;
        // the headers, then the sections
        let headers = header.headers.min(file.len() as u64);
        self.copy_in(image, pecheck::bytes(file, 0, headers).ok_or(BAD)?, false, false)?;
        for s in &header.sections {
            let (write, execute) = (s.flags & 0x8000_0000 != 0, s.flags & 0x2000_0000 != 0);
            let mut page = (image + s.rva) & !(PAGE - 1);
            while page < image + s.rva + s.length {
                self.map(page, write, execute)?;
                page += PAGE;
            }
            if s.copy > 0 {
                let data = pecheck::bytes(file, s.raw, s.copy).ok_or(BAD)?;
                self.copy_in(image + s.rva, data, write, execute)?;
            }
        }
        // base relocations: the image does not lie where it was linked to
        const RELOCATION: &str = "damaged PE file: the relocation table is broken";
        let delta = image.wrapping_sub(image_base);
        let mut at = 0;
        while relocations != 0 && at + 8 <= relocation_size {
            let (page, block) = (
                self.read_dword(image + relocations + at).map_err(|_| RELOCATION)? as u64,
                self.read_dword(image + relocations + at + 4).map_err(|_| RELOCATION)? as u64,
            );
            if block < 8 || at + block > relocation_size {
                return Err(RELOCATION);
            }
            for j in 0..(block - 8) / 2 {
                let entry = self.read_word16(image + relocations + at + 8 + j * 2).map_err(|_| RELOCATION)?;
                match entry >> 12 {
                    0 => {}
                    10 => {
                        let target = image + page + (entry as u64 & 0xFFF);
                        let value = self.read_qword(target).map_err(|_| RELOCATION)?.wrapping_add(delta);
                        self.write_qword(target, value)?;
                    }
                    _ => return Err("unsupported relocation in the Windows program"),
                }
            }
            at += block;
        }
        // a DLL is known before its imports are filled: two DLLs may import from each other
        let main = module.is_none();
        if let Some(mut module) = module {
            (module.exports, module.directory) = self.exports(image);
            self.winx.dlls.push(module);
        }
        // imports: every function gets a stub
        const IMPORTS: &str = "damaged PE file: the import table is broken";
        // a bound against hostile tables: descriptors may all point at one long list
        let (mut descriptor, mut total) = (imports, 0);
        while imports != 0 {
            let (lookup, name, table) = (
                self.read_dword(image + descriptor).map_err(|_| IMPORTS)? as u64,
                self.read_dword(image + descriptor + 12).map_err(|_| IMPORTS)?,
                self.read_dword(image + descriptor + 16).map_err(|_| IMPORTS)? as u64,
            );
            if name == 0 && table == 0 {
                break;
            }
            if descriptor - imports >= IMPORT_DLLS * 20 {
                return Err("too many imports");
            }
            let dll = self.c_string(image + name as u64).map_err(|_| IMPORTS)?;
            let mut index = 0;
            loop {
                let thunk = if lookup != 0 { lookup } else { table };
                let value = self.read_qword(image + thunk + index * 8).map_err(|_| IMPORTS)?;
                if value == 0 {
                    break;
                }
                total += 1;
                if total > IMPORT_LIMIT {
                    return Err("too many imports");
                }
                let stem = Self::module_stem(&dll);
                let ordinal = (value >> 63 != 0).then_some(value & 0xFFFF);
                let function = if let Some(n) = ordinal {
                    // a well-known number of a system DLL is that function, any other keeps its DLL
                    ordinals::known(&stem, n).map_or_else(|| ordinals::stub_name(&stem, n), String::from)
                } else {
                    let mut text = Vec::new();
                    for k in 0..256 {
                        match self.read_byte(image + (value & 0x7FFF_FFFF) + 2 + k).map_err(|_| IMPORTS)? {
                            0 => break,
                            b => text.push(b),
                        }
                    }
                    String::from_utf8_lossy(&text).into_owned()
                };
                let found = self.resolve_import(&dll, &function, ordinal, depth, fetch);
                let stub = match found {
                    Some(address) => address,
                    None => self.stub_for(&function)?,
                };
                self.write_qword(image + table + index * 8, stub)?;
                index += 1;
            }
            descriptor += 20;
        }
        self.register_tls(image, tls)?;
        // relocations and imports were written into pages that are read-only by the section flags: lock them again
        // (a page that also belongs to a writable section stays writable)
        let writes = |page: u64| {
            header
                .sections
                .iter()
                .any(|s| s.flags & 0x8000_0000 != 0 && page + PAGE > image + s.rva && page < image + s.rva + s.length)
        };
        for s in &header.sections {
            let mut page = (image + s.rva) & !(PAGE - 1);
            while page < image + s.rva + s.length {
                if !writes(page) {
                    self.make_read_only(page);
                }
                page += PAGE;
            }
        }
        if !main {
            return Ok((image.checked_add(entry).filter(|&e| e < WIN_MAPPINGS).ok_or(BAD)?, size));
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
        self.tls_thread(TLS_ARRAY)?;
        self.windows = true;
        self.guard_stack();
        self.next_mapping = self.next_mapping.max(WIN_MAPPINGS);
        self.gs_base = WIN_AREA;
        let entry = image.checked_add(entry).filter(|&e| e < WIN_MAPPINGS).ok_or(BAD)?;
        // DLLs that came with the program run their DllMain first: a stub calls them, then jumps to the real entry
        let init = core::mem::take(&mut self.winx.init);
        if init.is_empty() {
            return Ok((entry, size));
        }
        self.write_qword(DLL_TABLE - 8, entry)?;
        if init.len() > DLL_CALLS {
            return Err("too many DLLs to start");
        }
        for (i, (main, module)) in init.iter().enumerate() {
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
    /// An import by ordinal is looked up in the export table by its number.
    fn resolve_import(
        &mut self,
        dll: &str,
        function: &str,
        ordinal: Option<u64>,
        depth: u32,
        fetch: &mut Fetch<'_>,
    ) -> Option<u64> {
        let base = self.load_library(dll, depth, fetch)?;
        let wanted = ordinal.map_or_else(|| String::from(function), |n| alloc::format!("#{n}"));
        self.export_address(base, &wanted, depth, fetch)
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
        if let Some(address) = self.winx.stubs.get(name) {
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
            self.winx.stubs.insert(String::from(name), address);
            return Ok(address);
        }
        if USER_NAMES.contains(&name) {
            return self.resolve_import("derpbase", name, None, 0, &mut None).ok_or("derpbase.dll does not load");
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
                "$thread_gate" => "ThreadGate",
                "$process_gate" => "ProcessGate",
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
        self.winx.stubs.insert(String::from(name), address);
        Ok(address)
    }
}
