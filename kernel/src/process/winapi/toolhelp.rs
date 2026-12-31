//! Lists of processes and modules: toolhelp snapshots and the psapi functions. A program sees itself and the
//! processes it started, never anything else of the system.

use super::*;
use core::sync::atomic::Ordering;

/// Snapshot handles are this plus the slot.
const SNAP_BASE: u64 = 0x5900_0000;
const SNAPSHOTS: usize = 32;
const SNAP_PROCESS: u64 = 2;
const SNAP_THREAD: u64 = 4;
const THREAD_ENTRY: usize = 28;
/// Most threads a snapshot lists (a process has no more than `limits::threads`, a family only so many processes).
const THREADS: usize = 4096;
const SNAP_MODULE: u64 = 8 | 0x10;
const NO_MORE_FILES: u32 = 18;
const BAD_LENGTH: u32 = 24;
const INVALID_PARAMETER: u32 = 87;
const ACCESS_DENIED: u32 = 5;
const INSUFFICIENT_BUFFER: u32 = 122;

struct ProcessEntry {
    id: u32,
    parent: u32,
    threads: u32,
    name: String,
}

#[derive(Clone)]
struct ModuleEntry {
    base: u64,
    size: u64,
    path: String, // as Windows would name it
}

impl ModuleEntry {
    fn name(&self) -> &str {
        self.path.rsplit('\\').next().unwrap_or("")
    }
}

/// An open snapshot and how far each list was read.
pub(super) struct Snapshot {
    processes: Vec<ProcessEntry>,
    modules: Vec<ModuleEntry>,
    process_at: usize,
    module_at: usize,
    threads: Vec<(u32, u32)>, // thread id and the process it belongs to
    thread_at: usize,
}

/// Copies `text` into a fixed character field of a record, always ending in a zero.
fn put_field(record: &mut [u8], at: usize, characters: usize, text: &str, wide: bool) {
    let field = &mut record[at..at + characters * if wide { 2 } else { 1 }];
    if wide {
        for (i, unit) in text.encode_utf16().take(characters - 1).enumerate() {
            field[i * 2..i * 2 + 2].copy_from_slice(&unit.to_le_bytes());
        }
    } else {
        let n = text.len().min(characters - 1);
        field[..n].copy_from_slice(&text.as_bytes()[..n]);
    }
}

fn put_u32(record: &mut [u8], at: usize, value: u32) {
    record[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

impl Process {
    /// This process and the ones of its run that have not ended.
    fn processes(&mut self) -> Vec<ProcessEntry> {
        let table: Vec<(u32, Arc<Own>)> = self.shared.table.lock().clone();
        let alive = table.into_iter().filter(|(id, own)| *id == self.id || !own.ended.load(Ordering::Acquire));
        alive
            .map(|(id, own)| {
                let (parent, path) = own.image.lock().clone();
                let name = path.rsplit(['/', '\\']).next().unwrap_or("").into();
                ProcessEntry { id, parent, threads: own.live.load(Ordering::Acquire), name }
            })
            .collect()
    }

    /// The threads of the processes of `processes`.
    fn threads(&mut self) -> Vec<(u32, u32)> {
        let table: Vec<(u32, Arc<Own>)> = self.shared.table.lock().clone();
        let alive = table.into_iter().filter(|(id, own)| *id == self.id || !own.ended.load(Ordering::Acquire));
        let threads = alive.flat_map(|(id, own)| own.targets.ids().into_iter().map(move |tid| (tid, id)));
        threads.take(THREADS).collect()
    }

    /// `Thread32First/Next`.
    fn next_thread(&mut self, handle: u64, out: u64, first: bool) -> Result<(), u32> {
        if (self.peek32(out) as usize) < THREAD_ENTRY {
            return Err(BAD_LENGTH);
        }
        let snapshot = self.snapshot_at(handle).ok_or(6u32)?;
        if first {
            snapshot.thread_at = 0;
        }
        let (thread, process) = *snapshot.threads.get(snapshot.thread_at).ok_or(NO_MORE_FILES)?;
        snapshot.thread_at += 1;
        let mut record = [0u8; THREAD_ENTRY];
        put_u32(&mut record, 0, THREAD_ENTRY as u32);
        put_u32(&mut record, 8, thread);
        put_u32(&mut record, 12, process);
        put_u32(&mut record, 16, 8); // the normal priority
        self.copy_out(out, &record).map_err(|_| INVALID_PARAMETER)
    }

    /// The program and its DLLs.
    fn modules(&mut self) -> Vec<ModuleEntry> {
        let pe = self.read_dword(IMAGE + 0x3C).unwrap_or(0) as u64;
        let size = self.read_dword(IMAGE + pe.min(PAGE) + 24 + 56).unwrap_or(0) as u64;
        let program = self.winx.program.clone();
        let files: Vec<(u64, u64, String)> = self.winx.dlls.iter().map(|d| (d.base, d.size, d.path.clone())).collect();
        let install = self.installation().clone();
        [(IMAGE, size, program)]
            .into_iter()
            .chain(files)
            .map(|(base, size, path)| ModuleEntry { base, size, path: install.windows_name(&path) })
            .collect()
    }

    fn snapshot(&mut self, flags: u64, id: u32) -> Result<u64, u32> {
        let modules = flags & SNAP_MODULE != 0;
        if modules && id != 0 && id != self.id {
            // the modules of another process are not read while it runs
            return Err(ACCESS_DENIED);
        }
        let processes = if flags & SNAP_PROCESS != 0 { self.processes() } else { Vec::new() };
        let modules = if modules { self.modules() } else { Vec::new() };
        let threads = if flags & SNAP_THREAD != 0 { self.threads() } else { Vec::new() };
        let snapshot = Snapshot { processes, modules, process_at: 0, module_at: 0, threads, thread_at: 0 };
        let slots = &mut self.winx.snapshots;
        let slot = match slots.iter().position(Option::is_none) {
            Some(slot) => slot,
            None if slots.len() < SNAPSHOTS => {
                slots.push(None);
                slots.len() - 1
            }
            None => return Err(8),
        };
        slots[slot] = Some(snapshot);
        Ok(SNAP_BASE + slot as u64)
    }

    fn snapshot_at(&mut self, handle: u64) -> Option<&mut Snapshot> {
        let slot = handle.checked_sub(SNAP_BASE)? as usize;
        self.winx.snapshots.get_mut(slot)?.as_mut()
    }

    /// `Process32First/Next` and `Module32First/Next`.
    fn next_entry(&mut self, handle: u64, out: u64, modules: bool, first: bool, wide: bool) -> Result<(), u32> {
        let size = match (modules, wide) {
            (false, true) => 568,
            (false, false) => 304,
            (true, true) => 1080,
            (true, false) => 568,
        };
        if self.peek32(out) < size as u32 {
            return Err(BAD_LENGTH);
        }
        let id = self.id;
        let snapshot = self.snapshot_at(handle).ok_or(6u32)?;
        let mut record = alloc::vec![0u8; size];
        put_u32(&mut record, 0, size as u32);
        if modules {
            if first {
                snapshot.module_at = 0;
            }
            let entry = snapshot.modules.get(snapshot.module_at).ok_or(NO_MORE_FILES)?.clone();
            snapshot.module_at += 1;
            put_u32(&mut record, 4, 1);
            put_u32(&mut record, 8, id);
            put_u32(&mut record, 12, 0xFFFF);
            put_u32(&mut record, 16, 0xFFFF);
            record[24..32].copy_from_slice(&entry.base.to_le_bytes());
            put_u32(&mut record, 32, entry.size as u32);
            record[40..48].copy_from_slice(&entry.base.to_le_bytes());
            put_field(&mut record, 48, 256, entry.name(), wide);
            put_field(&mut record, if wide { 560 } else { 304 }, 260, &entry.path, wide);
        } else {
            if first {
                snapshot.process_at = 0;
            }
            let entry = snapshot.processes.get(snapshot.process_at).ok_or(NO_MORE_FILES)?;
            put_u32(&mut record, 8, entry.id);
            put_u32(&mut record, 28, entry.threads);
            put_u32(&mut record, 32, entry.parent);
            put_u32(&mut record, 36, 8); // the normal priority
            put_field(&mut record, 44, 260, &entry.name, wide);
            snapshot.process_at += 1;
        }
        self.copy_out(out, &record).map_err(|_| INVALID_PARAMETER)
    }

    /// Writes an array of numbers of `width` bytes and how many bytes all of them need.
    fn put_array(&mut self, out: u64, room: u64, needed: u64, values: &[u64], width: usize) -> bool {
        let fit = values.len().min((room & 0xFFFF_FFFF) as usize / width);
        let data: Vec<u8> = values[..fit].iter().flat_map(|v| v.to_le_bytes()[..width].to_vec()).collect();
        if !self.accessible(needed, 4, true) || self.copy_out(out, &data).is_err() {
            return false;
        }
        self.store_dword(needed, (values.len() * width) as u32);
        true
    }

    /// The path of the module `module` (0: the program) of the process `handle` (this one, or a child's program).
    fn module_path(&mut self, handle: u64, module: u64) -> Result<String, u32> {
        let id = self.process_handle(handle).ok_or(6u32)?;
        if id == self.id {
            let module = if module == 0 { IMAGE } else { module };
            return self.modules().into_iter().find(|m| m.base == module).map(|m| m.path).ok_or(126);
        }
        if module != 0 && module != IMAGE {
            return Err(ACCESS_DENIED);
        }
        let own = self.shared.table.lock().iter().find(|(i, _)| *i == id).map(|(_, own)| own.clone());
        let path = own.ok_or(INVALID_PARAMETER)?.image.lock().1.clone();
        Ok(self.installation().windows_name(&path))
    }
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let answer = |p: &mut Process, result: Result<u64, u32>, failed: u64| {
        Done::Return(result.unwrap_or_else(|error| {
            p.set_error(error);
            failed
        }))
    };
    let wide = name.ends_with('W');
    let bare = name.strip_prefix("K32").unwrap_or(name);
    match bare {
        "CreateToolhelp32Snapshot" => {
            let made = p.snapshot(a[0], a[1] as u32);
            answer(p, made, u64::MAX)
        }
        "CloseHandle" if (SNAP_BASE..SNAP_BASE + SNAPSHOTS as u64).contains(&a[0]) => {
            let done = p.snapshot_at(a[0]).is_some();
            if done {
                p.winx.snapshots[(a[0] - SNAP_BASE) as usize] = None;
            }
            answer(p, if done { Ok(1) } else { Err(6) }, 0)
        }
        "Process32First" | "Process32FirstW" | "Process32Next" | "Process32NextW" => {
            let done = p.next_entry(a[0], a[1], false, name.contains("First"), wide);
            answer(p, done.map(|()| 1), 0)
        }
        "Module32First" | "Module32FirstW" | "Module32Next" | "Module32NextW" => {
            let done = p.next_entry(a[0], a[1], true, name.contains("First"), wide);
            answer(p, done.map(|()| 1), 0)
        }
        "Thread32First" | "Thread32Next" => {
            let done = p.next_thread(a[0], a[1], name == "Thread32First");
            answer(p, done.map(|()| 1), 0)
        }
        "EnumProcesses" => {
            let ids: Vec<u64> = p.processes().iter().map(|e| e.id as u64).collect();
            Done::Return(p.put_array(a[0], a[1], a[2], &ids, 4) as u64)
        }
        // EnumProcessModules(process, modules, bytes, &needed): of this process
        "EnumProcessModules" => {
            if p.process_handle(a[0]) != Some(p.id) {
                return answer(p, Err(ACCESS_DENIED), 0);
            }
            let bases: Vec<u64> = p.modules().iter().map(|m| m.base).collect();
            Done::Return(p.put_array(a[1], a[2], a[3], &bases, 8) as u64)
        }
        "GetModuleBaseNameA" | "GetModuleBaseNameW" | "GetModuleFileNameExA" | "GetModuleFileNameExW" => {
            let size = a[3] & 0xFFFF_FFFF;
            let found = p.module_path(a[0], a[1]).map(|path| match bare.starts_with("GetModuleBaseName") {
                true => String::from(path.rsplit('\\').next().unwrap_or("")),
                false => path,
            });
            let written = found.map(|text| {
                let needed = p.put_chars(wide, a[2], size, &text);
                if needed >= size { size.saturating_sub(1) } else { needed }
            });
            answer(p, written, 0)
        }
        // QueryFullProcessImageName(process, flags, buffer, &size)
        "QueryFullProcessImageNameA" | "QueryFullProcessImageNameW" => {
            let size = p.peek32(a[3]) as u64;
            let done = p.module_path(a[0], 0).and_then(|path| {
                let length = if wide { path.encode_utf16().count() } else { path.len() } as u64;
                if length >= size {
                    return Err(INSUFFICIENT_BUFFER);
                }
                p.put_chars(wide, a[2], size, &path);
                p.store_dword(a[3], length as u32);
                Ok(1)
            });
            answer(p, done, 0)
        }
        _ => Done::Next,
    }
}
