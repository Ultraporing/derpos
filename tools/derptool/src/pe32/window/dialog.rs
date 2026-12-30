//! `Z32DLG.EXE`: a 32 bit program with a menu, an accelerator table and a dialog from its own resources, and a message
//! box; the loops of those run in `derpbase32.dll`. Wrong handles, names and pointers are answered with an error. It
//! ends with 9, or with a code of its own for the first answer that is wrong.

use super::{At, Number, Own, Program, Value};
use crate::pe32::{BASE, DATA, TEXT};

const USER32: &[&str] = &[
    "RegisterClassExW",
    "CreateWindowExW",
    "DefWindowProcW",
    "GetMessageW",
    "TranslateMessage",
    "DispatchMessageW",
    "PostQuitMessage",
    "LoadMenuW",
    "GetMenu",
    "AppendMenuW",
    "CheckMenuItem",
    "GetMenuState",
    "SetMenu",
    "LoadAcceleratorsW",
    "TranslateAcceleratorW",
    "DialogBoxParamW",
    "EndDialog",
    "SetDlgItemInt",
    "GetDlgItemInt",
    "MessageBoxW",
];
/// The resources: numbers and kinds.
const MENU: u32 = 5;
const DIALOG: u32 = 6;
const ACCELERATORS: u32 = 7;
/// An address no program has.
const NOWHERE: u32 = 0xFFFF_FF00;

fn words(values: &[u16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn dwords(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn text(value: &str) -> Vec<u8> {
    value.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// One popup "Context" with two items.
fn menu() -> Vec<u8> {
    let mut menu = words(&[0, 0, 0x90]);
    menu.extend(text("&Context"));
    menu.extend(words(&[0, 501]));
    menu.extend(text("&First thing"));
    menu.extend(words(&[0x80, 502]));
    menu.extend(text("&Second thing"));
    menu
}

/// A number, OK (the default button) and Cancel.
fn dialog() -> Vec<u8> {
    let mut dialog = dwords(&[0x80C8_0080, 0]);
    dialog.extend(words(&[3, 0, 0, 150, 70, 0, 0]));
    dialog.extend(text("A dialog of a 32 bit program"));
    let controls: [(u32, [u16; 4], u16, u16, &str); 3] = [
        (0, [20, 14, 60, 10], 12, 0x82, "0"),
        (0x0001_0001, [20, 40, 45, 14], 1, 0x80, "OK"),
        (0x0001_0000, [80, 40, 45, 14], 2, 0x80, "Cancel"),
    ];
    for (style, place, id, class, label) in controls {
        dialog.resize(dialog.len().next_multiple_of(4), 0);
        dialog.extend(dwords(&[style | 0x5000_0000, 0]));
        dialog.extend(words(&place));
        dialog.extend(words(&[id, 0xFFFF, class]));
        dialog.extend(text(label));
        dialog.extend(words(&[0]));
    }
    dialog
}

impl Program {
    /// The resource directory, in the data: kind, name, one language each.
    fn resources(&mut self, list: &[(u32, u32, Vec<u8>)]) {
        let directory = |id: u32, to: u32| [dwords(&[0, 0, 0]), words(&[0, 1]), dwords(&[id, to])].concat();
        let top = 16 + list.len() * 8;
        // per resource: its names and languages (24 bytes each) and the entry that describes the data
        let each = 24 + 24 + 16;
        let mut tree = [dwords(&[0, 0, 0]), words(&[0, list.len() as u16])].concat();
        for (i, (kind, ..)) in list.iter().enumerate() {
            tree.extend(dwords(&[*kind, 0x8000_0000 | (top + i * each) as u32]));
        }
        let at = self.space(top + list.len() * each);
        let start = at - BASE;
        for (i, (_, name, data)) in list.iter().enumerate() {
            let base = (top + i * each) as u32;
            let place = self.space(data.len());
            let from = (place - BASE - DATA) as usize;
            self.data[from..from + data.len()].copy_from_slice(data);
            tree.extend(directory(*name, 0x8000_0000 | (base + 24)));
            tree.extend(directory(0x409, base + 48));
            tree.extend(dwords(&[place - BASE, data.len() as u32, 0, 0]));
        }
        let from = (at - BASE - DATA) as usize;
        self.data[from..from + tree.len()].copy_from_slice(&tree);
        self.resources = (start, self.space(0) - BASE - start);
    }
}

/// The dialog's procedure; returns where in the code it starts.
fn dialog_procedure(p: &mut Program) -> u32 {
    let start = p.function();
    p.put(&[0x55, 0x89, 0xE5, 0x53]); // push ebp; mov ebp, esp; push ebx
    p.output();
    let mut ends = Vec::new();
    p.message(0x110, &mut ends, |p| {
        p.put(&[0x83, 0x7D, 0x14, 0x55]); // cmp lparam, 55h
        p.expect_equal();
        p.invoke("SetDlgItemInt", &[Own(8), Number(12), Number(42), Number(0)]);
        p.expect(1);
        p.print("dlg: initialized\r\n");
        p.number(&[0xB8], 1);
    });
    p.message(0x111, &mut ends, |p| {
        p.put(&[0x66, 0x83, 0x7D, 0x10, 1]); // cmp word wparam, IDOK
        let other = p.forward(&[0x0F, 0x85]);
        p.invoke("GetDlgItemInt", &[Own(8), Number(12), Number(0), Number(0)]);
        p.expect(42);
        p.invoke("EndDialog", &[Own(8), Number(33)]);
        p.land(other);
        p.number(&[0xB8], 1);
    });
    p.put(&[0x31, 0xC0]);
    for end in ends {
        p.land(end);
    }
    p.put(&[0x5B, 0x5D, 0xC2, 0x10, 0x00]); // pop ebx; pop ebp; ret 16
    start
}

/// The window's procedure: the commands of the menu and of the accelerator.
fn procedure(p: &mut Program, dialog: u32, words: (u32, u32)) -> u32 {
    let start = p.function();
    p.put(&[0x55, 0x89, 0xE5, 0x53]);
    p.output();
    let mut ends = Vec::new();
    p.message(0x111, &mut ends, |p| {
        p.number(&[0x81, 0x7D, 0x10], 501); // cmp wparam, 501
        let other = p.forward(&[0x0F, 0x85]);
        p.print("dlg: menu\r\n");
        p.land(other);
        // 107 with the mark of an accelerator
        p.number(&[0x81, 0x7D, 0x10], 0x1_006B);
        let other = p.forward(&[0x0F, 0x85]);
        p.print("dlg: accelerator\r\n");
        p.invoke("DialogBoxParamW", &[Number(0), Number(DIALOG), Own(8), At(BASE + dialog), Number(0x55)]);
        p.expect(33);
        p.print("dlg: dialog answered\r\n");
        // MB_YESNO
        p.invoke("MessageBoxW", &[Own(8), At(words.0), At(words.1), Number(4)]);
        p.expect(6);
        p.print("dlg: box answered\r\n");
        p.invoke("PostQuitMessage", &[Number(9)]);
        p.land(other);
        p.put(&[0x31, 0xC0]);
    });
    p.invoke("DefWindowProcW", &[Own(8), Own(12), Own(16), Own(20)]);
    for end in ends {
        p.land(end);
    }
    p.put(&[0x5B, 0x5D, 0xC2, 0x10, 0x00]);
    start
}

/// What is not there or not an address is refused.
fn hostile(p: &mut Program, menu: u32) {
    p.invoke("LoadMenuW", &[Number(0), Number(99)]);
    p.expect(0);
    p.invoke("LoadAcceleratorsW", &[Number(0), Number(99)]);
    p.expect(0);
    p.invoke("DialogBoxParamW", &[Number(0), Number(99), Number(0), Number(0), Number(0)]);
    p.expect(u32::MAX);
    p.invoke("AppendMenuW", &[Number(0x1234_5678), Number(0), Number(1), Number(NOWHERE)]);
    p.expect(0);
    // a text that is nowhere: an item without one
    p.invoke("AppendMenuW", &[Value(menu), Number(0), Number(900), Number(NOWHERE)]);
    p.expect(1);
    p.invoke("SetMenu", &[Number(0x200_0FFF), Value(menu)]);
    p.expect(0);
    p.invoke("TranslateAcceleratorW", &[Number(0), Number(0x1234), Number(0)]);
    p.expect(0);
    p.print("dlg: bad arguments refused\r\n");
}

pub fn dialogs() -> Vec<u8> {
    let imports: Vec<_> = USER32.iter().map(|&n| ("USER32.dll", n)).collect();
    let mut p = Program::new(&imports);
    let accelerators = words(&[0x80 | 0x09, b'R' as u16, 107, 0]);
    p.resources(&[(4, MENU, menu()), (5, DIALOG, dialog()), (9, ACCELERATORS, accelerators)]);
    let (title, name) = (p.wide("32 bit dialogs"), p.wide("Derp32Dialogs"));
    let words = (p.wide("Is this a 32 bit program?"), p.wide("A question"));
    let (hwnd, menu, table, message) = (p.space(4), p.space(4), p.space(4), p.space(32));
    let class = p.space(48);
    let offset = (class - BASE - DATA) as usize;
    p.set(offset, 48);
    p.set(offset + 32, 6);
    p.pointer(offset + 40, name);

    let start = p.forward(&[0xE9]);
    let dialog_at = dialog_procedure(&mut p);
    let window = procedure(&mut p, dialog_at, words);
    p.pointer(offset + 8, BASE + window);
    p.land(start);

    p.output();
    p.invoke("LoadMenuW", &[Number(0), Number(MENU)]);
    p.address(&[0xA3], menu);
    p.expect_some();
    p.invoke("LoadAcceleratorsW", &[Number(0), Number(ACCELERATORS)]);
    p.address(&[0xA3], table);
    p.expect_some();
    p.invoke("RegisterClassExW", &[At(class)]);
    p.expect_some();
    let n = Number;
    let create =
        [n(0), At(name), At(title), n(0x10CF_0000), n(100), n(100), n(416), n(239), n(0), Value(menu), n(0), n(0)];
    p.invoke("CreateWindowExW", &create);
    p.address(&[0xA3], hwnd);
    p.expect_some();
    p.invoke("GetMenu", &[Value(hwnd)]);
    p.address(&[0x3B, 0x05], menu); // cmp eax, [menu]
    p.expect_equal();
    // MF_CHECKED: not checked before, checked after
    p.invoke("CheckMenuItem", &[Value(menu), n(501), n(8)]);
    p.expect(0);
    p.invoke("GetMenuState", &[Value(menu), n(501), n(0)]);
    p.expect(8);
    hostile(&mut p, menu);
    p.print("dlg: created\r\n");

    let top = p.code.len();
    p.invoke("GetMessageW", &[At(message), n(0), n(0), n(0)]);
    p.put(&[0x85, 0xC0]);
    let out = p.forward(&[0x0F, 0x8E]); // jle
    p.invoke("TranslateAcceleratorW", &[Value(hwnd), Value(table), At(message)]);
    p.put(&[0x85, 0xC0]);
    let taken = p.forward(&[0x0F, 0x85]); // jnz
    p.invoke("TranslateMessage", &[At(message)]);
    p.invoke("DispatchMessageW", &[At(message)]);
    p.land(taken);
    let back = (top as i64 - (p.code.len() as i64 + 5)) as u32;
    p.number(&[0xE9], back);
    p.land(out);
    p.print("dlg: loop ended\r\n");
    p.number(&[0xB8], 9);
    p.put(&[0xC3]);
    debug_assert!(TEXT + (p.code.len() as u32) < DATA);
    p.file(false)
}
