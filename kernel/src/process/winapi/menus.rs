//! Menus: `CreateMenu`, `AppendMenu`, `SetMenu` and friends. The menus themselves and what is open on the screen are
//! in gui/native_menu.rs; `TrackPopupMenu` waits in the program (derpbase.dll), so that its windows are still served.

use super::*;
use crate::gui::native_menu::{self as menus, MF_BYPOSITION, MF_CHECKED, MF_DISABLED, MF_GRAYED, MF_SEPARATOR};
use crate::gui::native_place;

const NONE: u64 = u32::MAX as u64;
const MF_BITMAP: u64 = 0x4;
const MF_OWNERDRAW: u64 = 0x100;

impl Process {
    fn menu_insert(&mut self, menu: u64, at: usize, [flags, id, text]: [u64; 3], wide: bool) -> bool {
        let flags = flags & 0xFFFF_FFFF;
        let text = if flags & (MF_SEPARATOR as u64 | MF_BITMAP | MF_OWNERDRAW) != 0 || text == 0 {
            String::new()
        } else if wide {
            self.wide(text, 256).unwrap_or_default()
        } else {
            self.cstr(text, 256).unwrap_or_default()
        };
        menus::insert(self.id as u32, menu, at, flags as u32, id, &text)
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let owner = p.id as u32;
    let found = |key: u64, flags: u64| menus::find(owner, a[0], key, flags as u32);
    let result = match name {
        "CreateMenu" | "CreatePopupMenu" => menus::create(owner),
        "DestroyMenu" => menus::destroy(owner, a[0]) as u64,
        // AppendMenu(menu, flags, id or submenu, text)
        "AppendMenuW" | "AppendMenuA" => {
            p.menu_insert(a[0], usize::MAX, [a[1], a[2], a[3]], name.ends_with('W')) as u64
        }
        // InsertMenu(menu, before, flags, id or submenu, text)
        "InsertMenuW" | "InsertMenuA" => {
            let text = p.stack_argument(rsp, 0);
            // by command id the target may be in a submenu: the new item goes there
            let (menu, at) = found(a[1], a[2]).unwrap_or((a[0], usize::MAX));
            p.menu_insert(menu, at, [a[2] & !(MF_BYPOSITION as u64), a[3], text], name.ends_with('W')) as u64
        }
        "DeleteMenu" | "RemoveMenu" => found(a[1], a[2]).is_some_and(|f| menus::remove(owner, f)) as u64,
        "CheckMenuItem" => {
            found(a[1], a[2]).and_then(|f| menus::set_flags(owner, f, MF_CHECKED, a[2] as u32)).map_or(NONE, u64::from)
        }
        "EnableMenuItem" => found(a[1], a[2])
            .and_then(|f| menus::set_flags(owner, f, MF_GRAYED | MF_DISABLED, a[2] as u32))
            .map_or(NONE, u64::from),
        "GetMenuState" => {
            found(a[1], a[2]).and_then(|f| menus::items(f.0).get(f.1).map(|i| i.flags as u64)).unwrap_or(NONE)
        }
        "GetSubMenu" if menus::valid(owner, a[0]) => menus::items(a[0]).get(a[1] as u32 as usize).map_or(0, |i| i.sub),
        "GetMenuItemCount" if menus::valid(owner, a[0]) => menus::items(a[0]).len() as u64,
        "GetMenuItemCount" => NONE,
        "GetMenuItemID" if menus::valid(owner, a[0]) => {
            let items = menus::items(a[0]);
            items.get(a[1] as u32 as usize).filter(|i| i.sub == 0).map_or(NONE, |i| i.id)
        }
        "GetMenuItemID" => NONE,
        "GetSubMenu" => 0,
        "SetMenu" => match window_of(p, a[0]) {
            Some(id) if a[1] == 0 || menus::valid(owner, a[1]) => {
                native_place::set_menu(id, a[1]);
                1
            }
            _ => 0,
        },
        "GetMenu" => window_of(p, a[0]).and_then(|id| crate::gui::native::peek(id, |w| w.menu)).unwrap_or(0),
        "DrawMenuBar" => {
            crate::gui::native::touch();
            window_of(p, a[0]).is_some() as u64
        }
        // DerpMenuOpen(menu, x, y, window) and DerpMenuResult(window): the two halves of TrackPopupMenu
        "DerpMenuOpen" => match window_of(p, a[3]) {
            Some(id) if menus::valid(owner, a[0]) && crate::gui::active() => {
                let near = crate::gui::native::near;
                menus::open(id, a[0], (near(a[1] as i32), near(a[2] as i32)), true);
                1
            }
            _ => 0,
        },
        "DerpMenuResult" => match window_of(p, a[0]) {
            Some(id) => menus::result(id).unwrap_or(u64::MAX),
            None => 0,
        },
        _ => return Done::Next,
    };
    Done::Return(result)
}
