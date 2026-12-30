//! Menu, dialog and other resources of a loaded module (the `.rsrc` directory of its image), and `LoadMenu`. The image is
//! the program's own memory; every offset is checked against the resource directory's size all the same.

pub const RT_MENU: u32 = 4;
pub const RT_DIALOG: u32 = 5;

/// The kind of optional header of the program's own images, and where its data directories begin.
const MAGIC: u16 = if cfg!(target_arch = "x86") { 0x10B } else { 0x20B };
const DIRECTORIES: usize = if cfg!(target_arch = "x86") { 96 } else { 112 };

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> usize;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateMenu() -> isize;
    fn CreatePopupMenu() -> isize;
    fn AppendMenuW(menu: isize, flags: u32, id: usize, text: *const u16) -> i32;
}

/// # Safety
/// `at` points to readable memory of that size.
pub unsafe fn read<T: Copy>(at: *const u8) -> T {
    unsafe { at.cast::<T>().read_unaligned() }
}

struct Directory {
    base: *const u8,
    size: u32,
}

impl Directory {
    fn word(&self, at: u32) -> Option<u32> {
        // SAFETY: inside the resource directory
        (at.checked_add(2)? <= self.size).then(|| unsafe { read::<u16>(self.base.add(at as usize)) } as u32)
    }

    fn dword(&self, at: u32) -> Option<u32> {
        (at.checked_add(4)? <= self.size).then(|| unsafe { read::<u32>(self.base.add(at as usize)) })
    }

    /// Is the name of an entry the one asked for: a number below 0x10000, else a string (compared without case)?
    fn named(&self, entry: u32, wanted: usize) -> Option<bool> {
        if wanted < 0x1_0000 {
            return Some(entry as usize == wanted);
        }
        if entry & 0x8000_0000 == 0 {
            return Some(false);
        }
        let at = entry & 0x7FFF_FFFF;
        let length = self.word(at)?;
        let upper = |c: u32| if (97..=122).contains(&c) { c - 32 } else { c };
        for n in 0..length.min(256) {
            // SAFETY: the program's string, read up to the first difference
            let c = unsafe { read::<u16>((wanted as *const u8).add(n as usize * 2)) } as u32;
            if upper(c) != upper(self.word(at + 2 + n * 2)?) {
                return Some(false);
            }
        }
        Some(unsafe { read::<u16>((wanted as *const u8).add(length.min(256) as usize * 2)) } == 0)
    }

    /// The target of the entry with this name in the directory at `at`; `None` as name takes the first.
    fn entry(&self, at: u32, wanted: Option<usize>) -> Option<u32> {
        let count = self.word(at.checked_add(12)?)? + self.word(at.checked_add(14)?)?;
        for n in 0..count {
            let entry = at.checked_add(16)?.checked_add(n.checked_mul(8)?)?;
            if match wanted {
                Some(name) => self.named(self.dword(entry)?, name)?,
                None => true,
            } {
                return self.dword(entry + 4);
            }
        }
        None
    }
}

/// The data of a resource of `module` (0: the program); `name` is MAKEINTRESOURCE or a string.
pub fn find(module: usize, kind: u32, name: usize) -> Option<*const u8> {
    find_sized(module, kind as usize, name).map(|(data, _)| data)
}

/// As `find`, with the size of the data; `kind` may be a string too.
pub fn find_sized(module: usize, kind: usize, name: usize) -> Option<(*const u8, usize)> {
    // SAFETY: a module handle is the address of its image, whose headers the loader checked
    unsafe {
        let module = if module == 0 { GetModuleHandleW(core::ptr::null()) } else { module };
        let image = module as *const u8;
        if read::<u16>(image) != 0x5A4D {
            return None;
        }
        let optional = image.add(read::<u32>(image.add(0x3C)) as usize + 24);
        if read::<u16>(optional) != MAGIC || read::<u32>(optional.add(DIRECTORIES - 4)) < 3 {
            return None;
        }
        let (rva, size) = (read::<u32>(optional.add(DIRECTORIES + 16)), read::<u32>(optional.add(DIRECTORIES + 20)));
        let image_size = read::<u32>(optional.add(56));
        if rva == 0 || rva.checked_add(size)? > image_size {
            return None;
        }
        let directory = Directory { base: image.add(rva as usize), size };
        let below = |target: u32| (target & 0x8000_0000 != 0).then_some(target & 0x7FFF_FFFF);
        let types = directory.entry(0, Some(kind)).and_then(below)?;
        let names = directory.entry(types, Some(name)).and_then(below)?;
        let leaf = directory.entry(names, None)?;
        let (data, size) = (directory.dword(leaf)?, directory.dword(leaf.checked_add(4)?)?);
        (data.checked_add(size)? <= image_size).then(|| (image.add(data as usize), size as usize))
    }
}

const MF_END: u16 = 0x80;
const MF_POPUP: u16 = 0x10;
const MF_SEPARATOR: u32 = 0x800;

/// Appends the items of one level of a menu template to `menu`; answers where the level ends.
///
/// # Safety
/// `at` points into a menu template that ends its levels with MF_END.
unsafe fn level(menu: isize, mut at: *const u8, depth: u32) -> Option<*const u8> {
    for _ in 0..64 {
        let flags = unsafe { read::<u16>(at) };
        at = unsafe { at.add(2) };
        let mut id = 0;
        if flags & MF_POPUP == 0 {
            id = unsafe { read::<u16>(at) } as usize;
            at = unsafe { at.add(2) };
        }
        let text = at.cast::<u16>();
        let mut length = 0;
        while length < 256 && unsafe { read::<u16>(at.add(length * 2)) } != 0 {
            length += 1;
        }
        at = unsafe { at.add(length * 2 + 2) };
        if flags & MF_POPUP != 0 {
            if depth >= 8 {
                return None;
            }
            let popup = unsafe { CreatePopupMenu() };
            at = unsafe { level(popup, at, depth + 1)? };
            unsafe { AppendMenuW(menu, (flags & !MF_END) as u32, popup as usize, text) };
        } else {
            let separator = if id == 0 && length == 0 { MF_SEPARATOR } else { 0 };
            unsafe { AppendMenuW(menu, (flags & !MF_END) as u32 | separator, id, text) };
        }
        if flags & MF_END != 0 {
            return Some(at);
        }
    }
    None
}

/// Appends the items of one level of a `MENUEX` template; answers where the level ends. An item is type, state, id,
/// flags and text, padded to four bytes from the start of the template; a submenu has a help id before its items.
///
/// # Safety
/// `base + at` points into a menu template that marks the last item of each level.
unsafe fn extended_level(menu: isize, base: *const u8, mut at: usize, depth: u32) -> Option<usize> {
    const POPUP: u16 = 0x01;
    const END: u16 = 0x80;
    // MFS_GRAYED (two bits, MF_GRAYED here) and MFS_CHECKED
    const GRAYED: u32 = 0x3;
    const CHECKED: u32 = 0x8;
    for _ in 0..64 {
        let [kind, state, id]: [u32; 3] = unsafe { read(base.add(at)) };
        let flags: u16 = unsafe { read(base.add(at + 12)) };
        let text = unsafe { base.add(at + 14) }.cast::<u16>();
        let mut length = 0;
        while length < 256 && unsafe { read::<u16>(text.add(length).cast()) } != 0 {
            length += 1;
        }
        at = (at + 14 + length * 2 + 2 + 3) & !3;
        let mut made = (kind & MF_SEPARATOR) | (state & CHECKED) | u32::from(state & GRAYED != 0);
        if flags & POPUP != 0 {
            if depth >= 8 {
                return None;
            }
            let popup = unsafe { CreatePopupMenu() };
            at = unsafe { extended_level(popup, base, at + 4, depth + 1)? };
            made |= u32::from(MF_POPUP);
            unsafe { AppendMenuW(menu, made, popup as usize, text) };
        } else {
            unsafe { AppendMenuW(menu, made, id as usize, text) };
        }
        if flags & END != 0 {
            return Some(at);
        }
    }
    None
}

/// A menu from a template in memory, of the standard kind (version 0) or `MENUEX` (version 1).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn LoadMenuIndirectW(template: *const u8) -> isize {
    if template.is_null() {
        return 0;
    }
    let version = unsafe { read::<u16>(template) };
    if version > 1 {
        return 0;
    }
    let menu = unsafe { CreateMenu() };
    let skip = unsafe { read::<u16>(template.add(2)) } as usize;
    let read_all = match version {
        0 => unsafe { level(menu, template.add(4 + skip), 0) }.is_some(),
        _ => unsafe { extended_level(menu, template, 4 + skip, 0) }.is_some(),
    };
    if read_all { menu } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn LoadMenuW(module: usize, name: usize) -> isize {
    find(module, RT_MENU, name).map_or(0, |template| unsafe { LoadMenuIndirectW(template) })
}
