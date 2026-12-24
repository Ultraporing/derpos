//! Accelerator tables (`CreateAcceleratorTable`, `LoadAccelerators`) and `TranslateAccelerator`, which turns a key
//! message into the `WM_COMMAND` of its entry. The tables are the program's own data, kept here in fixed room.

use crate::resources::{self, read};
use crate::user32::{Msg, SendMessageW, WM_COMMAND};
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

const TABLES: usize = 16;
const ENTRIES: usize = 128;
/// Handles are this plus the slot: nothing a program could mistake for a pointer.
const BASE: usize = 0xACCE_0000;

const FVIRTKEY: u8 = 0x01;
const FSHIFT: u8 = 0x04;
const FCONTROL: u8 = 0x08;
const FALT: u8 = 0x10;
/// The last entry of a table resource.
const FLAST: u16 = 0x80;

const RT_ACCELERATOR: u32 = 9;
const WM_KEYDOWN: u32 = 0x0100;
const WM_CHAR: u32 = 0x0102;
const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_SYSCHAR: u32 = 0x0106;

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetKeyState(key: i32) -> i16;
    fn IsWindowEnabled(window: isize) -> i32;
    fn GetMenu(window: isize) -> isize;
    fn GetMenuState(menu: isize, id: u32, flags: u32) -> u32;
}

/// The number of entries of each table, 0 for a free slot; an entry is flags, key and command in one word.
static LENGTHS: [AtomicUsize; TABLES] = [const { AtomicUsize::new(0) }; TABLES];
static ENTRY: [[AtomicU64; ENTRIES]; TABLES] = [const { [const { AtomicU64::new(0) }; ENTRIES] }; TABLES];
/// The resource a loaded table came from (0 for a created one), and how often it was handed out.
static SOURCE: [AtomicUsize; TABLES] = [const { AtomicUsize::new(0) }; TABLES];
static USES: [AtomicUsize; TABLES] = [const { AtomicUsize::new(0) }; TABLES];

fn pack(flags: u8, key: u16, command: u16) -> u64 {
    u64::from(flags) | u64::from(key) << 16 | u64::from(command) << 32
}

/// Takes a free slot for `count` entries, which `entry` reads; the handle, or 0.
fn make(count: usize, mut entry: impl FnMut(usize) -> u64) -> usize {
    let count = count.min(ENTRIES);
    if count == 0 {
        return 0;
    }
    for (slot, (length, entries)) in LENGTHS.iter().zip(&ENTRY).enumerate() {
        if length.compare_exchange(0, count, Relaxed, Relaxed).is_ok() {
            for (n, to) in entries.iter().take(count).enumerate() {
                to.store(entry(n), Relaxed);
            }
            if let (Some(source), Some(uses)) = (SOURCE.get(slot), USES.get(slot)) {
                source.store(0, Relaxed);
                uses.store(1, Relaxed);
            }
            return BASE + slot;
        }
    }
    0
}

/// `ACCEL` entries of 6 bytes: flags, a pad, the key and the command.
///
/// # Safety
/// `entries` points to `count` of them.
unsafe fn create(entries: *const u8, count: i32) -> usize {
    if entries.is_null() {
        return 0;
    }
    make(count.max(0) as usize, |n| unsafe {
        let at = entries.add(n * 6);
        pack(read::<u8>(at), read::<u16>(at.add(2)), read::<u16>(at.add(4)))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CreateAcceleratorTableW(entries: *const u8, count: i32) -> usize {
    unsafe { create(entries, count) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CreateAcceleratorTableA(entries: *const u8, count: i32) -> usize {
    unsafe { create(entries, count) }
}

#[unsafe(no_mangle)]
pub extern "system" fn DestroyAcceleratorTable(table: usize) -> i32 {
    let slot = table.wrapping_sub(BASE);
    let (Some(length), Some(uses)) = (LENGTHS.get(slot), USES.get(slot)) else { return 0 };
    if length.load(Relaxed) == 0 {
        return 0;
    }
    if uses.fetch_sub(1, Relaxed) <= 1 {
        length.store(0, Relaxed);
    }
    1
}

/// The resource has entries of 8 bytes (flags, key, command, pad), the last one marked.
fn load(module: usize, name: usize) -> usize {
    let Some(data) = resources::find(module, RT_ACCELERATOR, name) else { return 0 };
    // the same resource again is the same table
    for (slot, (source, length)) in SOURCE.iter().zip(&LENGTHS).enumerate() {
        if source.load(Relaxed) == data as usize && length.load(Relaxed) != 0 {
            if let Some(uses) = USES.get(slot) {
                uses.fetch_add(1, Relaxed);
            }
            return BASE + slot;
        }
    }
    // SAFETY: the program's resource, read up to its last entry
    let word = |n: usize, at: usize| unsafe { read::<u16>(data.add(n * 8 + at)) };
    let count = (0..ENTRIES).find(|&n| word(n, 0) & FLAST != 0).map_or(ENTRIES, |last| last + 1);
    let table = make(count, |n| pack((word(n, 0) & !FLAST) as u8, word(n, 2), word(n, 4)));
    if let Some(source) = SOURCE.get(table.wrapping_sub(BASE)) {
        source.store(data as usize, Relaxed);
    }
    table
}

#[unsafe(no_mangle)]
pub extern "system" fn LoadAcceleratorsW(module: usize, name: usize) -> usize {
    load(module, name)
}

/// Only numbered resources: the names of the others are UTF-16.
#[unsafe(no_mangle)]
pub extern "system" fn LoadAcceleratorsA(module: usize, name: usize) -> usize {
    if name < 0x1_0000 { load(module, name) } else { 0 }
}

/// The command of the entry that matches the key message, with Shift, Ctrl and Alt as of that message.
fn matching(table: usize, message: u32, key: usize) -> Option<u16> {
    let slot = table.wrapping_sub(BASE);
    let count = LENGTHS.get(slot)?.load(Relaxed);
    let typed = matches!(message, WM_CHAR | WM_SYSCHAR);
    // SAFETY: a plain call
    let held = |vk, flag| if unsafe { GetKeyState(vk) } < 0 { flag } else { 0 };
    let mods: u8 = held(0x10, FSHIFT) | held(0x11, FCONTROL) | held(0x12, FALT);
    ENTRY.get(slot)?.iter().take(count).find_map(|entry| {
        let entry = entry.load(Relaxed);
        let (flags, wanted) = (entry as u8, (entry >> 16) as u16 as usize);
        let virtual_key = flags & FVIRTKEY != 0;
        let hit = wanted == key
            && if virtual_key {
                !typed && flags & (FSHIFT | FCONTROL | FALT) == mods
            } else {
                typed && flags & FALT == mods & FALT
            };
        hit.then_some((entry >> 32) as u16)
    })
}

/// 1 if the message was an accelerator: its `WM_COMMAND` has then been sent (unless the window is disabled or the
/// menu item of the command is greyed).
unsafe fn translate(window: isize, table: usize, msg: *const Msg) -> i32 {
    if msg.is_null() {
        return 0;
    }
    // SAFETY: the program's message
    let msg = unsafe { &*msg };
    if !matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN | WM_CHAR | WM_SYSCHAR) {
        return 0;
    }
    let Some(command) = matching(table, msg.message, msg.wparam) else { return 0 };
    // SAFETY: the kernel checks the handles
    unsafe {
        let menu = GetMenu(window);
        let state = if menu == 0 { u32::MAX } else { GetMenuState(menu, command.into(), 0) };
        let greyed = state != u32::MAX && state & 3 != 0;
        if IsWindowEnabled(window) != 0 && !greyed {
            SendMessageW(window, WM_COMMAND, 0x1_0000 | usize::from(command), 0);
        }
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn TranslateAcceleratorW(window: isize, table: usize, msg: *const Msg) -> i32 {
    unsafe { translate(window, table, msg) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn TranslateAcceleratorA(window: isize, table: usize, msg: *const Msg) -> i32 {
    unsafe { translate(window, table, msg) }
}
