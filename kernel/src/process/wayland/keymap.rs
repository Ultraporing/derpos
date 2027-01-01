//! The keyboard layout of DerpOS as an XKB keymap, which `wl_keyboard.keymap` hands to the client in shared memory:
//! toolkits turn key codes into text with it (libxkbcommon).

use super::*;
use crate::keymap::{current_layout, is_dead};
use alloc::format;

/// The set 1 codes of a layout's 48 keys, in the order of its strings.
fn main_keys() -> impl Iterator<Item = u16> {
    (0x02..=0x0D).chain(0x10..=0x1B).chain(0x1E..=0x29).chain(0x2B..=0x35).chain([0x56])
}

/// Keys with the same meaning in every layout, by their Linux code.
const FIXED: [(u16, &str); 53] = [
    (1, "Escape"),
    (14, "BackSpace"),
    (15, "Tab"),
    (28, "Return"),
    (29, "Control_L"),
    (42, "Shift_L"),
    (54, "Shift_R"),
    (55, "KP_Multiply"),
    (56, "Alt_L"),
    (57, "space"),
    (58, "Caps_Lock"),
    (59, "F1"),
    (60, "F2"),
    (61, "F3"),
    (62, "F4"),
    (63, "F5"),
    (64, "F6"),
    (65, "F7"),
    (66, "F8"),
    (67, "F9"),
    (68, "F10"),
    (71, "KP_7"),
    (72, "KP_8"),
    (73, "KP_9"),
    (74, "KP_Subtract"),
    (75, "KP_4"),
    (76, "KP_5"),
    (77, "KP_6"),
    (78, "KP_Add"),
    (79, "KP_1"),
    (80, "KP_2"),
    (81, "KP_3"),
    (82, "KP_0"),
    (83, "KP_Decimal"),
    (87, "F11"),
    (88, "F12"),
    (96, "KP_Enter"),
    (97, "Control_R"),
    (98, "KP_Divide"),
    (102, "Home"),
    (103, "Up"),
    (104, "Prior"),
    (105, "Left"),
    (106, "Right"),
    (107, "End"),
    (108, "Down"),
    (109, "Next"),
    (110, "Insert"),
    (111, "Delete"),
    (125, "Super_L"),
    (126, "Super_R"),
    (127, "Menu"),
    (99, "Print"),
];

const TYPES: &str = r#"xkb_types "derpos" {
type "ONE_LEVEL" { modifiers = none; level_name[Level1] = "Any"; };
type "TWO_LEVEL" { modifiers = Shift; map[Shift] = Level2; };
type "ALPHABETIC" { modifiers = Shift+Lock; map[Shift] = Level2; map[Lock] = Level2; };
type "FOUR_LEVEL" { modifiers = Shift+Mod5; map[Shift] = Level2; map[Mod5] = Level3; map[Shift+Mod5] = Level4; };
type "FOUR_LETTER" { modifiers = Shift+Lock+Mod5; map[Shift] = Level2; map[Lock] = Level2; map[Mod5] = Level3;
map[Shift+Mod5] = Level4; map[Lock+Mod5] = Level3; map[Shift+Lock+Mod5] = Level4; };
};
xkb_compatibility "derpos" {
interpret Caps_Lock { action = LockMods(modifiers = Lock); };
interpret Any+AnyOf(all) { action = SetMods(modifiers = modMapMods); };
};
"#;

fn symbol(c: char) -> String {
    match c {
        ' ' => String::from("NoSymbol"),
        '\u{300}' => String::from("dead_grave"),
        '\u{301}' => String::from("dead_acute"),
        '\u{302}' => String::from("dead_circumflex"),
        '\u{303}' => String::from("dead_tilde"),
        '\u{308}' => String::from("dead_diaeresis"),
        c if is_dead(c) => String::from("NoSymbol"),
        c => format!("U{:04X}", c as u32),
    }
}

/// The keymap as text, without its final NUL.
pub fn text() -> String {
    let layout = current_layout();
    let levels =
        [layout.normal, layout.shift, layout.altgr, layout.altgr_shift].map(|level| level.chars().collect::<Vec<_>>());
    let third = !levels[2].is_empty();
    let mut codes = String::new();
    let mut keys = String::new();
    let mut key = |code: u16, kind: &str, symbols: String| {
        let n = code + 8;
        codes += &format!("<K{n}> = {n};\n");
        keys += &format!("key <K{n}> {{ type = \"{kind}\", symbols[Group1] = [ {symbols} ] }};\n");
    };
    for (index, set1) in main_keys().enumerate() {
        let level = |n: usize| levels[n].get(index).copied().unwrap_or(' ');
        let (low, high) = (level(0), level(1));
        let letter = low.is_alphabetic() && low != high && low.to_uppercase().next() == Some(high);
        let (kind, count) = match (third, letter) {
            (true, true) => ("FOUR_LETTER", 4),
            (true, false) => ("FOUR_LEVEL", 4),
            (false, true) => ("ALPHABETIC", 2),
            (false, false) => ("TWO_LEVEL", 2),
        };
        let symbols: Vec<String> = (0..count).map(|n| symbol(level(n))).collect();
        key(set1, kind, symbols.join(", "));
    }
    for (code, name) in FIXED {
        key(code, "ONE_LEVEL", String::from(name));
    }
    key(100, "ONE_LEVEL", String::from(if third { "ISO_Level3_Shift" } else { "Alt_R" }));
    let altgr = if third { "modifier_map Mod5 { <K108> };\n" } else { "modifier_map Mod1 { <K108> };\n" };
    format!(
        "xkb_keymap {{\nxkb_keycodes \"derpos\" {{\nminimum = 8;\nmaximum = 255;\n{codes}}};\n{TYPES}\
         xkb_symbols \"derpos\" {{\nname[Group1] = \"{}\";\n{keys}modifier_map Shift {{ <K50>, <K62> }};\n\
         modifier_map Lock {{ <K66> }};\nmodifier_map Control {{ <K37>, <K105> }};\n\
         modifier_map Mod1 {{ <K64> }};\n{altgr}}};\n}};\n",
        layout.code
    )
}

/// The text and its NUL in a sealed memory file, charged to the client.
pub fn file(text: &str, account: Arc<AtomicU64>) -> Option<OpenFile> {
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(0);
    let memory = memfd::MemFd::sealed(&bytes, account)?;
    Some(OpenFile {
        pipe: None,
        device: None,
        path: String::new(),
        data: Arc::default(),
        at: Arc::default(),
        writing: false,
        dir: false,
        ranged: None,
        special: Some(fds::Special::Memory(memory)),
    })
}
