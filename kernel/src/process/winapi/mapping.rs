//! File mappings: `CreateFileMapping`, `OpenFileMapping`, `MapViewOfFile`, `UnmapViewOfFile`, `FlushViewOfFile`.
//!
//! A mapping owns a block of the program's memory. Over a file it holds the file's bytes (files are held whole, see
//! `mmap`), over the page file (handle -1) it is zeros; every view of it is the same memory, so views and threads
//! share it. Views that are asked to copy on write get a private copy of their part. What a writable file view held
//! is written back to the file when the view is unmapped, flushed or the program ends, and the program's own open
//! handles of that file are brought up to date, so that closing them does not store an older copy. Only the pages that
//! differ from what the mapping held when it was made or last written back are stored (a hash per page), so that a
//! view nobody wrote to cannot overwrite newer data. A view that only reads is a read-only alias of the pages.
//!
//! The handle is an object block like those of `sync.rs`, but the kernel's own list decides what a handle means: a
//! forged handle finds nothing. Pages cannot be given back to the system: a block that is let go is used again for
//! the next mapping of about its size and the same rights. Read-only blocks are not (their pages would have to become
//! writable again).

use super::memapi::rights;
use super::sync::FILE_MAPPING;
use super::*;

/// Offsets of views are multiples of this (64 KiB).
const GRANULE: u64 = 0x1_0000;
/// The most mappings, views and spare blocks the kernel keeps for a program: it decides how many there would be.
const KEPT: usize = 1024;
const KEPT_VIEWS: usize = 4096;
const KEPT_FREE: usize = 64;
const FILE_MAP_COPY: u64 = 1;
const FILE_MAP_WRITE: u64 = 2;
const SEC_IMAGE: u64 = 0x100_0000;
const WRITE_CHUNK: u64 = 1 << 20;

struct View {
    address: u64,
    length: u64,
    offset: u64,               // where it starts in the mapping
    copy: Option<(u64, u64)>,  // the private block of a copy on write view: start and pages
    alias: Option<(u64, u64)>, // the read-only second mapping of the pages of a reading view: start and pages
    plain: bool,               // a private copy that only reads: its pages were made read-only
}

struct Mapping {
    handle: u64,
    base: u64,
    pages: u64,
    size: u64,
    protect: u32,     // the PAGE_* it was made with
    bits: u64,        // the rights of its block
    hashes: Vec<u64>, // of each page when it was made or last stored (stored mappings only)
    path: Option<String>,
    views: Vec<View>,
    closed: bool, // the last handle is gone, views remain
}

impl Mapping {
    /// Views of it are written back to its file.
    fn stored(&self) -> bool {
        self.path.is_some() && matches!(self.protect, 0x04 | 0x40)
    }
}

#[derive(Default)]
pub(super) struct Mappings {
    list: Vec<Mapping>,
    free: Vec<(u64, u64, u64)>, // spare writable blocks: start, pages and rights
    aliases: Vec<(u64, u64)>,   // address ranges of let go read-only views: start and pages
}

impl Process {
    fn mapping_fail(&mut self, error: u32) -> Done {
        self.win_error = error;
        Done::Return(0)
    }

    /// A block of `pages` pages: a spare one, zeroed, or new (over the bytes of the open file `descriptor`).
    fn map_block(&mut self, pages: u64, bits: u64, descriptor: Option<u64>) -> Option<(u64, u64)> {
        if descriptor.is_none() && bits & 2 != 0 {
            let spare = self.winx.mappings.free.iter().enumerate();
            let fits = spare.filter(|(_, (_, n, r))| *n >= pages && *n <= pages * 2 + 16 && *r == bits);
            let pick = fits.min_by_key(|(_, (_, n, _))| *n).map(|(i, _)| i);
            if let Some(i) = pick {
                let (base, n, _) = self.winx.mappings.free.swap_remove(i);
                for page in 0..n {
                    let Some(physical) = self.translate(base + page * PAGE, false) else {
                        // not usable now, but not lost
                        self.give_block((base, n), bits);
                        return None;
                    };
                    // SAFETY: a mapped page of this process
                    unsafe { core::ptr::write_bytes(physical as *mut u8, 0, PAGE as usize) }
                }
                return Some((base, n));
            }
        }
        let start = match descriptor {
            Some(fd) => self.mmap(0, pages * PAGE, bits, 0x2, fd, 0),
            None => self.mmap(0, pages * PAGE, bits, 0x22, u64::MAX, 0),
        };
        (start >= 0).then_some((start as u64, pages))
    }

    fn give_block(&mut self, (base, pages): (u64, u64), bits: u64) {
        if bits & 2 != 0 && self.winx.mappings.free.len() < KEPT_FREE {
            self.winx.mappings.free.push((base, pages, bits));
        }
    }

    /// The hash of the page at `address`.
    fn page_hash(&mut self, address: u64) -> Option<u64> {
        let physical = self.translate(address, false)? & !(PAGE - 1);
        // SAFETY: a mapped page of this process
        let words = unsafe { core::slice::from_raw_parts(physical as *const u64, (PAGE / 8) as usize) };
        Some(
            words
                .iter()
                .fold(0x9E37_79B9_7F4A_7C15, |h: u64, w| (h.rotate_left(5) ^ w).wrapping_mul(0x517C_C1B7_2722_0A95)),
        )
    }

    /// Stores what was changed in `length` bytes of mapping `i` from `from` on: the pages whose hash is not the one
    /// of the last time.
    fn write_back(&mut self, i: usize, from: u64, length: u64) -> bool {
        let m = &self.winx.mappings.list[i];
        let (path, base, size) = (m.path.clone().unwrap_or_default(), m.base, m.size);
        let end = from.saturating_add(length).min(size);
        let mut runs: Vec<(u64, u64)> = Vec::new(); // pages
        let mut fresh = Vec::new();
        for page in from / PAGE..end.div_ceil(PAGE) {
            let Some(hash) = self.page_hash(base + page * PAGE) else { continue };
            if self.winx.mappings.list[i].hashes.get(page as usize) == Some(&hash) {
                continue;
            }
            fresh.push((page, hash));
            match runs.last_mut() {
                Some(run) if run.1 == page => run.1 += 1,
                _ => runs.push((page, page + 1)),
            }
        }
        let mut whole = true;
        for (first, last) in runs {
            let (start, stop) = ((first * PAGE).max(from), (last * PAGE).min(end));
            if !self.store_range(&path, start, base + start, stop - start) {
                whole = false;
                continue;
            }
            // a page only counts as stored if all of it was (up to the end of the mapping)
            for &(page, hash) in fresh.iter().filter(|(p, _)| (first..last).contains(p)) {
                if start <= page * PAGE && (stop >= (page + 1) * PAGE || stop == size) {
                    if let Some(slot) = self.winx.mappings.list[i].hashes.get_mut(page as usize) {
                        *slot = hash;
                    }
                }
            }
        }
        whole
    }

    /// Writes `length` bytes of the program's memory at `address` into the file at `offset`, and into the program's
    /// open copies of the file.
    fn store_range(&mut self, path: &str, offset: u64, address: u64, length: u64) -> bool {
        let mut done = 0;
        while done < length {
            let n = (length - done).min(WRITE_CHUNK);
            if !self.accessible(address + done, n, false) {
                return false;
            }
            // SAFETY: just checked
            let bytes = unsafe { core::slice::from_raw_parts((address + done) as *const u8, n as usize) };
            let at = (offset + done) as usize;
            for file in self.files.iter_mut().flatten().filter(|f| f.path == path && !f.dir && f.ranged.is_none()) {
                if file.writing && file.data.len() < at + bytes.len() {
                    file.data.resize(at + bytes.len(), 0);
                }
                let end = file.data.len().min(at + bytes.len());
                if at < end {
                    file.data[at..end].copy_from_slice(&bytes[..end - at]);
                }
            }
            done += n;
        }
        let fd = self.open_named(path.into(), 2);
        if fd < 0 {
            return false;
        }
        let fd = fd as u64;
        if let Some(file) = self.file(fd) {
            file.set_at(offset as usize);
        }
        let mut done = 0;
        let mut whole = true;
        while done < length && whole {
            let n = (length - done).min(WRITE_CHUNK);
            whole = self.write(fd, address + done, n) == n as i64;
            done += n;
        }
        self.close(fd) >= 0 && whole
    }

    fn mapping_of(&mut self, handle: u64) -> Option<usize> {
        if self.object_kind(handle) != Some(FILE_MAPPING) {
            return None;
        }
        self.winx.mappings.list.iter().position(|m| m.handle == handle && !m.closed)
    }

    fn create_mapping(&mut self, args: [u64; 4], low: u64, name: u64, wide: bool) -> Done {
        let [file, _, protect, high] = args;
        if protect & SEC_IMAGE != 0 {
            return self.mapping_fail(87);
        }
        let Some(rights) = rights(protect) else { return self.mapping_fail(87) };
        let copy = matches!(protect & 0xFF, 0x08 | 0x80);
        let writing = !copy && rights & 2 != 0;
        let mut size = (high & 0xFFFF_FFFF) << 32 | (low & 0xFFFF_FFFF);
        let mut backing = None; // the file: descriptor, path, length
        if file != u64::MAX {
            let descriptor = file.wrapping_sub(HANDLE_BASE);
            let found = self.file(descriptor).filter(|f| !f.dir && f.pipe.is_none() && f.device.is_none());
            let Some((path, length, open_for_write)) = found.map(|f| (f.path.clone(), f.len(), f.writing)) else {
                return self.mapping_fail(6);
            };
            if size == 0 {
                size = length;
            }
            if size == 0 {
                return self.mapping_fail(1006);
            }
            // a file only grows under a writable mapping, and no mapping may write what the handle may not
            if writing && !open_for_write {
                return self.mapping_fail(5);
            }
            if size > length && !writing {
                return self.mapping_fail(8);
            }
            backing = Some((descriptor, path, length));
        } else if size == 0 {
            return self.mapping_fail(87);
        }
        if size > PAGE_LIMIT as u64 * PAGE || self.winx.mappings.list.len() >= KEPT {
            return self.mapping_fail(8);
        }
        let handle = self.create_named(name, wide, FILE_MAPPING, 0, 0);
        if handle == 0 || self.win_error == 183 {
            return Done::Return(handle); // no memory or name taken: the error is set
        }
        let pages = size.div_ceil(PAGE);
        let bits = if copy { rights & !2 } else { rights };
        let Some((base, pages)) = self.map_block(pages, bits, backing.as_ref().map(|b| b.0)) else {
            self.close_object(handle);
            return self.mapping_fail(8);
        };
        let mut path = None;
        if let Some((_, name, length)) = backing {
            // the bytes beyond the end of a file that has to grow are zeros: store them now, so that it is long enough
            if size > length && !self.store_range(&name, length, base + length, size - length) {
                self.close_object(handle);
                self.give_block((base, pages), if writing { bits } else { 0 });
                return self.mapping_fail(5);
            }
            path = Some(name);
        }
        let protect = protect as u32 & 0xFF;
        let mut hashes = Vec::new();
        if path.is_some() && matches!(protect, 0x04 | 0x40) {
            if hashes.try_reserve_exact(pages as usize).is_err() {
                self.close_object(handle);
                self.give_block((base, pages), if writing { bits } else { 0 });
                return self.mapping_fail(8);
            }
            for page in 0..pages {
                hashes.push(self.page_hash(base + page * PAGE).unwrap_or(0));
            }
        }
        self.winx.mappings.list.push(Mapping {
            handle,
            base,
            pages,
            size,
            protect,
            bits,
            hashes,
            path,
            views: Vec::new(),
            closed: false,
        });
        self.win_error = 0;
        Done::Return(handle)
    }

    fn open_mapping(&mut self, name: u64, wide: bool) -> Done {
        let Some(name) = self.text_of(name, -1, wide) else { return self.mapping_fail(87) };
        let found = self.named_object(&name).filter(|&h| self.mapping_of(h).is_some());
        match found {
            Some(handle) => {
                self.word(handle, sync::REFERENCES).fetch_add(1, Ordering::AcqRel);
                Done::Return(handle)
            }
            None => self.mapping_fail(2),
        }
    }

    fn map_view(&mut self, handle: u64, access: u64, offset: u64, bytes: u64, at: u64) -> Done {
        let Some(i) = self.mapping_of(handle) else { return self.mapping_fail(6) };
        if at != 0 {
            return self.mapping_fail(487); // a view at an address of the program's choice
        }
        if offset % GRANULE != 0 {
            return self.mapping_fail(1132);
        }
        let m = &self.winx.mappings.list[i];
        let (size, protect, base) = (m.size, m.protect, m.base);
        let read_only = matches!(protect, 0x02 | 0x20);
        if offset >= size || bytes > size - offset {
            return self.mapping_fail(5);
        }
        if access & (FILE_MAP_COPY | FILE_MAP_WRITE) != 0 && read_only {
            return self.mapping_fail(5);
        }
        let total: usize = self.winx.mappings.list.iter().map(|m| m.views.len()).sum();
        if total >= KEPT_VIEWS {
            return self.mapping_fail(8);
        }
        let length = if bytes == 0 { size - offset } else { bytes };
        let copy = matches!(protect, 0x08 | 0x80) || access & (FILE_MAP_COPY | FILE_MAP_WRITE) == FILE_MAP_COPY;
        let reading = access & (FILE_MAP_COPY | FILE_MAP_WRITE) == 0; // FILE_MAP_READ: the program may not write
        let mut view = View { address: base + offset, length, offset, copy: None, alias: None, plain: false };
        if copy {
            let Some((block, pages)) = self.map_block(length.div_ceil(PAGE), 3, None) else {
                return self.mapping_fail(8);
            };
            // SAFETY: both blocks are mapped and the view lies inside the mapping
            unsafe { core::ptr::copy_nonoverlapping((base + offset) as *const u8, block as *mut u8, length as usize) }
            (view.address, view.copy) = (block, Some((block, pages)));
            if reading {
                (0..pages).for_each(|page| self.make_read_only(block + page * PAGE));
                view.plain = true;
            }
        } else if reading && access & 0x20 == 0 && self.winx.mappings.list[i].bits & 2 != 0 {
            // (a view with FILE_MAP_EXECUTE keeps the mapping itself: the alias is not executable)
            let pages = length.div_ceil(PAGE);
            let spare = self.winx.mappings.aliases.iter().position(|&(_, n)| n == pages);
            let to = spare.map(|k| self.winx.mappings.aliases.swap_remove(k).0);
            let Some(start) = self.alias_read_only(base + offset, pages, to) else { return self.mapping_fail(8) };
            (view.address, view.alias) = (start, Some((start, pages)));
        }
        let address = view.address;
        self.winx.mappings.list[i].views.push(view);
        self.win_error = 0;
        Done::Return(address)
    }

    /// Releases a mapping whose handles are gone and whose views are, too.
    fn drop_mapping(&mut self, i: usize) {
        let m = self.winx.mappings.list.remove(i);
        self.give_block((m.base, m.pages), m.bits);
    }

    fn unmap_view(&mut self, address: u64) -> Done {
        let mut found = self.winx.mappings.list.iter().enumerate();
        let found = found.find_map(|(i, m)| m.views.iter().position(|v| v.address == address).map(|j| (i, j)));
        let Some((i, j)) = found else { return self.mapping_fail(487) };
        let view = self.winx.mappings.list[i].views.remove(j);
        if let Some(block) = view.copy {
            // writable again for the next use; a block that stays read only is not kept
            let writable = !view.plain || self.protect(block.0, block.1 * PAGE, 3) >= 0;
            if writable {
                self.give_block(block, 3);
            }
        } else if self.winx.mappings.list[i].stored() {
            self.write_back(i, view.offset, view.length);
        }
        if let Some((start, pages)) = view.alias {
            self.drop_alias(start, pages);
            if self.winx.mappings.aliases.len() < KEPT_FREE {
                self.winx.mappings.aliases.push((start, pages));
            }
        }
        let m = &self.winx.mappings.list[i];
        if m.closed && m.views.is_empty() {
            self.drop_mapping(i);
        }
        self.win_error = 0;
        Done::Return(1)
    }

    fn flush_view(&mut self, address: u64, bytes: u64) -> Done {
        let mut found = self.winx.mappings.list.iter().enumerate();
        let found = found.find_map(|(i, m)| {
            let inside = |v: &&View| (v.address..v.address + v.length).contains(&address);
            m.views
                .iter()
                .find(inside)
                .map(|v| (i, v.address + v.length - address, v.offset + address - v.address, v.copy.is_some()))
        });
        let Some((i, rest, offset, private)) = found else { return self.mapping_fail(87) };
        if bytes > rest {
            return self.mapping_fail(87);
        }
        if !private
            && self.winx.mappings.list[i].stored()
            && !self.write_back(i, offset, if bytes == 0 { rest } else { bytes })
        {
            return self.mapping_fail(29);
        }
        self.win_error = 0;
        Done::Return(1)
    }

    /// The last handle of a mapping was closed (`CloseHandle`): its views stay valid until they are unmapped.
    pub(super) fn mapping_closed(&mut self, handle: u64) {
        let Some(i) = self.winx.mappings.list.iter().position(|m| m.handle == handle && !m.closed) else { return };
        self.winx.mappings.list[i].closed = true;
        if self.winx.mappings.list[i].views.is_empty() {
            self.drop_mapping(i);
        }
    }

    /// The program ends: what its views of files hold is stored.
    pub(in crate::process) fn flush_mappings(&mut self) {
        for i in 0..self.winx.mappings.list.len() {
            if !self.winx.mappings.list[i].stored() {
                continue;
            }
            let views: Vec<(u64, u64)> = self.winx.mappings.list[i]
                .views
                .iter()
                .filter(|v| v.copy.is_none())
                .map(|v| (v.offset, v.length))
                .collect();
            for (offset, length) in views {
                self.write_back(i, offset, length);
            }
        }
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    match name {
        // CreateFileMapping(file, security, protect, size high, size low, name)
        "CreateFileMappingA" | "CreateFileMappingW" => {
            let (low, name_at) = (p.stack_argument(rsp, 0), p.stack_argument(rsp, 1));
            p.create_mapping(a, low, name_at, name.ends_with('W'))
        }
        "OpenFileMappingA" | "OpenFileMappingW" => p.open_mapping(a[2], name.ends_with('W')),
        // MapViewOfFile(mapping, access, offset high, offset low, bytes) and Ex with an address
        "MapViewOfFile" | "MapViewOfFileEx" => {
            let (bytes, at) = (p.stack_argument(rsp, 0), p.stack_argument(rsp, 1));
            let at = if name == "MapViewOfFileEx" { at } else { 0 };
            let offset = (a[2] & 0xFFFF_FFFF) << 32 | (a[3] & 0xFFFF_FFFF);
            p.map_view(a[0], a[1] & 0xFFFF_FFFF, offset, bytes, at)
        }
        "UnmapViewOfFile" => p.unmap_view(a[0]),
        "FlushViewOfFile" => p.flush_view(a[0], a[1]),
        _ => Done::Next,
    }
}
