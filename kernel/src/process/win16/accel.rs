//! Keyboard accelerators of 16 bit programs: `TranslateAccelerator` turns a key message into the `WM_COMMAND` of the
//! table's entry and runs the window procedure with it. `GetKeyState` answers about the modifier keys.

use super::api::{Call, Enter, Function, function};
use super::resources::{self, Name};
use crate::gui::native::{self, WM_CHAR, WM_COMMAND, WM_KEYDOWN, WM_SYSCHAR, WM_SYSKEYDOWN};
use crate::gui::native_menu::{self as menus, MF_DISABLED, MF_GRAYED};
use crate::input::Mods;

pub(super) const API: &[Function] = &[
    function("USER", 106, "GETKEYSTATE", 2, key_state),
    function("USER", 177, "LOADACCELERATORS", 6, load),
    function("USER", 178, "TRANSLATEACCELERATOR", 8, translate),
];

const FVIRTKEY: u8 = 0x01;
const FSHIFT: u8 = 0x04;
const FCONTROL: u8 = 0x08;
const FALT: u8 = 0x10;
const LAST: u8 = 0x80;

/// LoadAccelerators(instance, name)
fn load(call: &mut Call) -> Option<u32> {
    let at = call.far(0)?;
    let name = resources::name_at(call, at)?;
    Some(resources::handle_of(call, &Name::Number(resources::ACCELERATORS), &name) as u32)
}

/// The command of the key in the table: entries of flags (a byte), key and command (words), the last one marked.
fn command(table: &[u8], message: u32, key: u16, mods: u8) -> Option<u16> {
    let down = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
    let typed = matches!(message, WM_CHAR | WM_SYSCHAR);
    let held = |bit: u8| mods & bit != 0;
    for entry in table.chunks_exact(5) {
        let flags = entry[0];
        let wanted = u16::from_le_bytes([entry[1], entry[2]]);
        let fits = if flags & FVIRTKEY != 0 {
            down && key == wanted
                && held(Mods::SHIFT) == (flags & FSHIFT != 0)
                && held(Mods::CTRL) == (flags & FCONTROL != 0)
                && held(Mods::ALT) == (flags & FALT != 0)
        } else {
            // Ctrl and a letter type no character here: the key itself stands for the control code
            let control = down && held(Mods::CTRL) && (0x41..=0x5A).contains(&key) && wanted == key - 0x40;
            control || typed && key == wanted && held(Mods::ALT) == (flags & FALT != 0)
        };
        if fits {
            return Some(u16::from_le_bytes([entry[3], entry[4]]));
        }
        if flags & LAST != 0 {
            break;
        }
    }
    None
}

fn grayed(call: &Call, window: u32, command: u16) -> bool {
    let menu = native::peek(window, |w| w.menu).unwrap_or(0);
    let found = menus::find(call.process.id as u32, menu, command as u64, 0);
    found.is_some_and(|(menu, at)| menus::items(menu).get(at).is_some_and(|i| i.flags & (MF_GRAYED | MF_DISABLED) != 0))
}

/// TranslateAccelerator(window, table, message): 1 if the message was a command of the table.
fn translate(call: &mut Call) -> Option<u32> {
    let (at, table, handle) = (call.far(0)?, call.word(4)?, call.word(6)?);
    let data: [u8; 6] = call.read(at)?;
    let message = u16::from_le_bytes([data[2], data[3]]) as u32;
    let key = u16::from_le_bytes([data[4], data[5]]);
    let windows = &call.process.win16.as_ref()?.windows;
    let Some((id, procedure)) = windows.window(handle) else { return Some(0) };
    let mods = windows.mods;
    let found = resources::by_handle(call, table).and_then(|r| command(r.data(), message, key, mods));
    let Some(found) = found else { return Some(0) };
    // a window behind a modal dialog gets no commands, nor does a grayed or disabled item of the window's menu
    if native::peek(id, |w| w.disabled) == Some(false) && !grayed(call, id, found) {
        call.enter(Enter::new(procedure, (handle, WM_COMMAND as u16, found, 1 << 16), Some(1)));
    }
    Some(1)
}

/// GetKeyState of Shift, Ctrl and Alt: the high bit if the key was held with the last message.
fn key_state(call: &mut Call) -> Option<u32> {
    let key = call.word(0)?;
    let mods = call.process.win16.as_ref()?.windows.mods;
    let bit = match key {
        0x10 => Mods::SHIFT,
        0x11 => Mods::CTRL,
        0x12 => Mods::ALT,
        _ => 0,
    };
    Some(if mods & bit != 0 { 0xFF80 } else { 0 })
}

/// Checks of the table's matching, for `selftest`.
pub(super) fn selftest() -> bool {
    // Ctrl+O as a virtual key, then ^S as a character, the end, and an entry behind it
    let table = [0x09, 0x4F, 0, 1, 0, 0x80, 0x13, 0, 2, 0, 0x81, 0x41, 0, 3, 0];
    command(&table, WM_KEYDOWN, 0x4F, Mods::CTRL) == Some(1)
        && command(&table, WM_KEYDOWN, 0x4F, 0).is_none()
        && command(&table, WM_KEYDOWN, 0x4F, Mods::CTRL | Mods::SHIFT).is_none()
        && command(&table, WM_KEYDOWN, 0x53, Mods::CTRL) == Some(2)
        && command(&table, WM_CHAR, 0x13, 0) == Some(2)
        && command(&table, WM_KEYDOWN, 0x41, 0).is_none()
        && command(&table[..3], WM_KEYDOWN, 0x4F, Mods::CTRL).is_none()
}
