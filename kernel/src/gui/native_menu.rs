//! Menus of Windows programs: the menus a program makes (handles checked against their owner) and the one menu that
//! is open on the screen. The desktop draws and clicks them (menubar.rs); the Win32 calls are in winapi/menus.rs.

use super::native;
use crate::sync::Lock;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

pub const MENU_BASE: u64 = 0x7200_0000;
/// Height of the menu bar between the title and the client area.
pub const BAR: i32 = 20;
/// How deep popups may be opened: a program can put a menu into itself.
pub const DEPTH: usize = 8;
const MENUS_PER_PROGRAM: usize = 128;
const ITEMS: usize = 64;
const TEXT: usize = 64;

pub const MF_GRAYED: u32 = 0x1;
pub const MF_DISABLED: u32 = 0x2;
pub const MF_CHECKED: u32 = 0x8;
pub const MF_POPUP: u32 = 0x10;
pub const MF_BYPOSITION: u32 = 0x400;
pub const MF_SEPARATOR: u32 = 0x800;

#[derive(Clone)]
pub struct Item {
    pub id: u64,
    pub flags: u32,
    pub text: String,
    pub sub: u64, // the submenu, 0 for none
}

struct Menu {
    handle: u64,
    owner: u32,
    items: Vec<Item>,
}

/// The menu that is open: the popups from the first to the deepest, each with its place on the screen.
pub struct Open {
    pub window: u32,
    pub levels: Vec<(u64, i32, i32)>,
    /// A `TrackPopupMenu` waits for the choice instead of a `WM_COMMAND`.
    tracked: bool,
    chosen: u64,
}

static MENUS: Lock<Vec<Menu>> = Lock::new(Vec::new());
static OPEN: Lock<Option<Open>> = Lock::new(None);
static NEXT: AtomicU64 = AtomicU64::new(MENU_BASE);

pub fn create(owner: u32) -> u64 {
    let mut menus = MENUS.lock();
    if menus.iter().filter(|m| m.owner == owner).count() >= MENUS_PER_PROGRAM {
        return 0;
    }
    let handle = NEXT.fetch_add(1, Ordering::Relaxed);
    menus.push(Menu { handle, owner, items: Vec::new() });
    handle
}

fn with<R>(owner: u32, handle: u64, act: impl FnOnce(&mut Vec<Item>) -> R) -> Option<R> {
    let result = MENUS.lock().iter_mut().find(|m| m.owner == owner && m.handle == handle).map(|m| act(&mut m.items));
    native::touch();
    result
}

pub fn valid(owner: u32, handle: u64) -> bool {
    MENUS.lock().iter().any(|m| m.owner == owner && m.handle == handle)
}

/// The items, for drawing and for the questions a program asks.
pub fn items(handle: u64) -> Vec<Item> {
    MENUS.lock().iter().find(|m| m.handle == handle).map(|m| m.items.clone()).unwrap_or_default()
}

/// Adds an item before position `at` (at the end if there is none).
pub fn insert(owner: u32, handle: u64, at: usize, flags: u32, id: u64, text: &str) -> bool {
    let sub = if flags & MF_POPUP != 0 && valid(owner, id) { id } else { 0 };
    // the mnemonic marks are not shown, the accelerator text stands apart
    let text = text.chars().filter(|&c| c != '&').map(|c| if c == '\t' { ' ' } else { c }).take(TEXT).collect();
    with(owner, handle, |items| {
        if items.len() >= ITEMS {
            return false;
        }
        let at = at.min(items.len());
        items.insert(at, Item { id: if sub != 0 { 0 } else { id }, flags, text, sub });
        true
    })
    .unwrap_or(false)
}

/// Where the item is: by position, or by its command id in this menu and the ones below it.
pub fn find(owner: u32, handle: u64, key: u64, flags: u32) -> Option<(u64, usize)> {
    if flags & MF_BYPOSITION != 0 {
        let at = key as u32 as usize;
        return with(owner, handle, |items| (at < items.len()).then_some((handle, at))).flatten();
    }
    let mut pending = alloc::vec![handle];
    let mut seen = Vec::new();
    while let Some(menu) = pending.pop() {
        if seen.contains(&menu) || !valid(owner, menu) {
            continue;
        }
        seen.push(menu);
        let items = items(menu);
        if let Some(at) = items.iter().position(|i| i.sub == 0 && i.flags & MF_SEPARATOR == 0 && i.id == key) {
            return Some((menu, at));
        }
        pending.extend(items.iter().map(|i| i.sub).filter(|&s| s != 0));
    }
    None
}

/// Changes the bits `mask` of an item's flags; answers the bits from before.
pub fn set_flags(owner: u32, (menu, at): (u64, usize), mask: u32, value: u32) -> Option<u32> {
    with(owner, menu, |items| {
        let item = items.get_mut(at)?;
        let before = item.flags & mask;
        item.flags = item.flags & !mask | value & mask;
        Some(before)
    })
    .flatten()
}

pub fn remove(owner: u32, (menu, at): (u64, usize)) -> bool {
    with(owner, menu, |items| (at < items.len()).then(|| items.remove(at)).is_some()).unwrap_or(false)
}

/// `DestroyMenu`: the menu and its submenus.
pub fn destroy(owner: u32, handle: u64) -> bool {
    let mut pending = alloc::vec![handle];
    let mut any = false;
    let mut menus = MENUS.lock();
    while let Some(next) = pending.pop() {
        if let Some(at) = menus.iter().position(|m| m.owner == owner && m.handle == next) {
            pending.extend(menus.swap_remove(at).items.iter().map(|i| i.sub).filter(|&s| s != 0));
            any = true;
        }
    }
    drop(menus);
    native::touch();
    any
}

pub fn close_all(owner: u32) {
    MENUS.lock().retain(|m| m.owner != owner);
}

/// Opens a popup at (x, y) of the screen.
pub fn open(window: u32, menu: u64, (x, y): (i32, i32), tracked: bool) {
    *OPEN.lock() = Some(Open { window, levels: alloc::vec![(menu, x, y)], tracked, chosen: 0 });
    native::touch();
}

/// The window and popups that are open, to draw and to hit.
pub fn shown() -> Option<(u32, Vec<(u64, i32, i32)>)> {
    OPEN.lock().as_ref().filter(|o| !o.levels.is_empty()).map(|o| (o.window, o.levels.clone()))
}

/// Shows the submenu below level `level`, or none with `sub` 0.
pub fn descend(level: usize, sub: u64, at: (i32, i32)) {
    if let Some(o) = OPEN.lock().as_mut() {
        o.levels.truncate(level + 1);
        if sub != 0 && o.levels.len() < DEPTH {
            o.levels.push((sub, at.0, at.1));
        }
    }
    native::touch();
}

/// Closes what is open; `command` is what was chosen, 0 for nothing.
pub fn choose(command: u64) {
    let mut open = OPEN.lock();
    let Some(o) = open.as_mut() else { return };
    if o.levels.is_empty() {
        return;
    }
    o.levels.clear();
    o.chosen = command;
    let (window, tracked) = (o.window, o.tracked);
    if !tracked {
        *open = None;
    }
    drop(open);
    if !tracked && command != 0 {
        native::post(window, native::WM_COMMAND, command & 0xFFFF, 0);
    }
    native::touch();
}

/// For a waiting `TrackPopupMenu` of the window: None while its menu is open, then the choice (0 for none).
pub fn result(window: u32) -> Option<u64> {
    let mut open = OPEN.lock();
    match open.as_ref() {
        Some(o) if o.window == window && o.tracked && !o.levels.is_empty() => None,
        Some(o) if o.window == window && o.tracked => {
            let chosen = o.chosen;
            *open = None;
            Some(chosen)
        }
        _ => Some(0),
    }
}
