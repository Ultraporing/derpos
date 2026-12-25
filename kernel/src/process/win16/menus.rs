//! The menus of 16 bit programs: the Windows layer's (`gui/native_menu.rs`) behind small handles, and the menu
//! templates of the resources. A choice arrives as `WM_COMMAND` in the window's queue.

use super::api::{Call, Function, function};
use super::resources::{self, Name};
use crate::gui::native_menu::{self as menus, MF_BYPOSITION, MF_CHECKED, MF_DISABLED, MF_GRAYED, MF_SEPARATOR};
use crate::gui::native_place;
use alloc::string::String;

pub(super) const API: &[Function] = &[
    function("USER", 150, "LOADMENU", 6, load_menu),
    function("USER", 151, "CREATEMENU", 0, create_menu),
    function("USER", 152, "DESTROYMENU", 2, destroy_menu),
    function("USER", 154, "CHECKMENUITEM", 6, check_item),
    function("USER", 155, "ENABLEMENUITEM", 6, enable_item),
    function("USER", 157, "GETMENU", 2, get_menu),
    function("USER", 158, "SETMENU", 4, set_menu),
    function("USER", 159, "GETSUBMENU", 4, sub_menu),
    function("USER", 160, "DRAWMENUBAR", 2, draw_bar),
    function("USER", 263, "GETMENUITEMCOUNT", 2, item_count),
    function("USER", 264, "GETMENUITEMID", 4, item_id),
    function("USER", 411, "APPENDMENU", 10, append_menu),
    function("USER", 413, "DELETEMENU", 6, delete_menu),
    function("USER", 415, "CREATEPOPUPMENU", 0, create_menu),
];

/// Menu handles are `MENU + n`.
const MENU: u16 = 0x2000;
/// Menus one program may have; also the popups and items of one template.
const MENUS: usize = 128;
const ITEMS: usize = 256;
const MF_POPUP: u16 = 0x10;
const MF_END: u16 = 0x80;
const MF_BITMAP: u16 = 0x4;
const MF_OWNERDRAW: u16 = 0x100;

/// The Windows layer's menu of a handle of the program; 0 if it is none.
pub(super) fn native(call: &Call, handle: u16) -> u64 {
    let menus = call.process.win16.as_ref().map(|w| &w.windows.menus);
    handle.checked_sub(MENU).and_then(|n| menus?.get(n as usize).copied()).unwrap_or(0)
}

fn owner(call: &Call) -> u32 {
    call.process.id as u32
}

/// The program's handle of a menu of the Windows layer; a new one if it has none yet.
fn handle_of(call: &mut Call, menu: u64) -> u16 {
    let Some(win16) = call.process.win16.as_mut() else { return 0 };
    let table = &mut win16.windows.menus;
    let n = table.iter().position(|&m| m == menu).or_else(|| {
        let free = table.iter().position(|&m| m == 0);
        match free {
            Some(n) => table[n] = menu,
            None if table.len() < MENUS => table.push(menu),
            None => return None,
        }
        free.or(Some(table.len() - 1))
    });
    n.map_or(0, |n| MENU + n as u16)
}

fn new_menu(call: &mut Call) -> Option<(u16, u64)> {
    let menu = menus::create(owner(call));
    if menu == 0 {
        return None;
    }
    let handle = handle_of(call, menu);
    if handle == 0 {
        menus::destroy(owner(call), menu);
        return None;
    }
    Some((handle, menu))
}

fn create_menu(call: &mut Call) -> Option<u32> {
    Some(new_menu(call).map_or(0, |m| m.0 as u32))
}

/// Destroys the menu with its submenus; their handles are free again.
fn destroy(call: &mut Call, menu: u64) -> bool {
    let owner = owner(call);
    let done = menus::destroy(owner, menu);
    if let Some(win16) = call.process.win16.as_mut() {
        for slot in win16.windows.menus.iter_mut().filter(|m| **m != 0 && !menus::valid(owner, **m)) {
            *slot = 0;
        }
    }
    done
}

/// A window that goes takes its menu with it.
pub(super) fn destroy_of(call: &mut Call, window: u32) {
    let menu = crate::gui::native::peek(window, |w| w.menu).unwrap_or(0);
    if menu != 0 {
        destroy(call, menu);
    }
}

fn destroy_menu(call: &mut Call) -> Option<u32> {
    let handle = call.word(0)?;
    let menu = native(call, handle);
    Some(destroy(call, menu) as u32)
}

/// The text of a template or of `AppendMenu`: bytes, shown as Latin-1.
fn latin(text: &[u8]) -> String {
    text.iter().map(|&b| b as char).collect()
}

/// A 16 bit menu template: header (version 0, size of what follows), then items: flags, the id unless it is a popup,
/// the text; a popup's items follow it, `MF_END` ends a level. Answers the Windows layer's menu.
fn from_template(call: &mut Call, data: &[u8]) -> Option<u16> {
    if data.get(..2)? != [0, 0] {
        return None;
    }
    let skip = u16::from_le_bytes([*data.get(2)?, *data.get(3)?]) as usize;
    let (handle, menu) = new_menu(call)?;
    let mut left = ITEMS;
    match level(call, data, 4 + skip, menu, &mut left, 0) {
        Some(_) => Some(handle),
        None => {
            destroy(call, menu);
            None
        }
    }
}

fn level(call: &mut Call, data: &[u8], mut at: usize, menu: u64, left: &mut usize, depth: usize) -> Option<usize> {
    loop {
        *left = left.checked_sub(1)?;
        let flags = u16::from_le_bytes(data.get(at..at.checked_add(2)?)?.try_into().ok()?);
        at += 2;
        let mut id = 0;
        if flags & MF_POPUP == 0 {
            id = u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?);
            at += 2;
        }
        let length = data.get(at..)?.iter().position(|&b| b == 0)?;
        let text = latin(&data[at..at + length]);
        at += length + 1;
        let separator = if id == 0 && text.is_empty() { MF_SEPARATOR } else { 0 };
        let item_flags = (flags & !MF_END) as u32;
        if flags & MF_POPUP != 0 {
            if depth >= menus::DEPTH {
                return None;
            }
            let (_, popup) = new_menu(call)?;
            // inserted first: a failure below destroys it with its parent
            let attached = menus::insert(owner(call), menu, usize::MAX, item_flags, popup, &text);
            let end = level(call, data, at, popup, left, depth + 1);
            // a popup the full menu did not take would belong to nobody
            if !attached {
                destroy(call, popup);
            }
            at = end?;
        } else {
            menus::insert(owner(call), menu, usize::MAX, item_flags | separator, id as u64, &text);
        }
        if flags & MF_END != 0 {
            return Some(at);
        }
    }
}

/// The menu resource `name` as a new menu of the program; 0 if there is none or it is damaged.
pub(super) fn load(call: &mut Call, name: &Name) -> u16 {
    let data = resources::find(call, resources::MENU, name);
    data.and_then(|data| from_template(call, &data)).unwrap_or(0)
}

fn load_menu(call: &mut Call) -> Option<u32> {
    let at = call.far(0)?;
    let name = resources::name_at(call, at)?;
    Some(load(call, &name) as u32)
}

/// AppendMenu(menu, flags, id or submenu, text)
fn append_menu(call: &mut Call) -> Option<u32> {
    let (text_at, id, flags, handle) = (call.far(0)?, call.word(4)?, call.word(6)?, call.word(8)?);
    let none = flags & (MF_SEPARATOR as u16 | MF_BITMAP | MF_OWNERDRAW) != 0;
    let text = if none || text_at == Default::default() { String::new() } else { latin(&call.string(text_at)?) };
    let id = if flags & MF_POPUP != 0 { native(call, id) } else { id as u64 };
    let menu = native(call, handle);
    Some(menus::insert(owner(call), menu, usize::MAX, flags as u32, id, &text) as u32)
}

/// Where the item of (menu, item, flags) is: by position or by command id.
fn item(call: &Call, at: u32, handle: u16, key: u16) -> Option<(u64, usize)> {
    menus::find(owner(call), native(call, handle), key as u64, at & MF_BYPOSITION)
}

fn change(call: &mut Call, mask: u32) -> Option<u32> {
    let (flags, key, handle) = (call.word(0)? as u32, call.word(2)?, call.word(4)?);
    let before = item(call, flags, handle, key).and_then(|f| menus::set_flags(owner(call), f, mask, flags));
    Some(before.unwrap_or(0xFFFF))
}

fn check_item(call: &mut Call) -> Option<u32> {
    change(call, MF_CHECKED)
}

fn enable_item(call: &mut Call) -> Option<u32> {
    change(call, MF_GRAYED | MF_DISABLED)
}

fn delete_menu(call: &mut Call) -> Option<u32> {
    let (flags, key, handle) = (call.word(0)? as u32, call.word(2)?, call.word(4)?);
    let Some(found) = item(call, flags, handle, key) else { return Some(0) };
    let popup = menus::items(found.0).get(found.1).map_or(0, |i| i.sub);
    let removed = menus::remove(owner(call), found);
    // DeleteMenu destroys the popup of the item too
    if removed && popup != 0 {
        destroy(call, popup);
    }
    Some(removed as u32)
}

fn set_menu(call: &mut Call) -> Option<u32> {
    let (menu, handle) = (call.word(0)?, call.word(2)?);
    let found = native(call, menu);
    let window = call.process.win16.as_ref()?.windows.window(handle);
    match window {
        Some((id, _)) if menu == 0 || menus::valid(owner(call), found) => {
            native_place::set_menu(id, found);
            Some(1)
        }
        _ => Some(0),
    }
}

fn get_menu(call: &mut Call) -> Option<u32> {
    let handle = call.word(0)?;
    let window = call.process.win16.as_ref()?.windows.window(handle);
    let menu = window.and_then(|(id, _)| crate::gui::native::peek(id, |w| w.menu)).unwrap_or(0);
    Some(if menu == 0 { 0 } else { handle_of(call, menu) as u32 })
}

fn draw_bar(call: &mut Call) -> Option<u32> {
    call.word(0)?;
    crate::gui::native::touch();
    Some(0)
}

/// The items of a menu of the program; None if the handle is none.
fn items(call: &Call, handle: u16) -> Option<alloc::vec::Vec<menus::Item>> {
    let menu = native(call, handle);
    menus::valid(owner(call), menu).then(|| menus::items(menu))
}

fn sub_menu(call: &mut Call) -> Option<u32> {
    let (position, handle) = (call.word(0)? as usize, call.word(2)?);
    let sub = items(call, handle).and_then(|i| i.get(position).map(|i| i.sub)).unwrap_or(0);
    Some(if sub == 0 { 0 } else { handle_of(call, sub) as u32 })
}

fn item_count(call: &mut Call) -> Option<u32> {
    let handle = call.word(0)?;
    Some(items(call, handle).map_or(0xFFFF, |i| i.len() as u32))
}

fn item_id(call: &mut Call) -> Option<u32> {
    let (position, handle) = (call.word(0)? as usize, call.word(2)?);
    let items = items(call, handle);
    let item = items.as_ref().and_then(|i| i.get(position)).filter(|i| i.sub == 0);
    Some(item.map_or(0xFFFF, |i| i.id as u32 & 0xFFFF))
}
