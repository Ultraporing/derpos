//! Russian (JCUKEN). The letters need Cyrillic glyphs in the kernel's font; `keymap::drawable` checks that.

use super::Layout;

pub const RU: Layout = Layout {
    code: "ru",
    name: "Russian",
    short: "RU",
    normal: concat!("1234567890-=", "йцукенгшщзхъ", "фывапролджэё", "\\ячсмитьбю.", "<"),
    shift: concat!("!\"№;%:?*()_+", "ЙЦУКЕНГШЩЗХЪ", "ФЫВАПРОЛДЖЭЁ", "/ЯЧСМИТЬБЮ,", ">"),
    altgr: "",
    altgr_shift: "",
};
