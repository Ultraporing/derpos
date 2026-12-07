//! English, German-speaking, Dutch and Polish layouts and the alternative English ones.
//! Rows of each level: 0x02..=0x0D, 0x10..=0x1B, 0x1E..=0x29, 0x2B..=0x35, 0x56.

use super::Layout;

pub const US: Layout = Layout {
    code: "us",
    name: "English (US)",
    short: "EN",
    normal: concat!("1234567890-=", "qwertyuiop[]", "asdfghjkl;'`", "\\zxcvbnm,./", "<"),
    shift: concat!("!@#$%^&*()_+", "QWERTYUIOP{}", "ASDFGHJKL:\"~", "|ZXCVBNM<>?", ">"),
    altgr: "",
    altgr_shift: "",
};

/// US with dead keys on ' " ` ~ ^ and AltGr letters (like "US international, AltGr dead keys" without the dead AltGr).
pub const US_INTL: Layout = Layout {
    code: "us-intl",
    name: "English (US, international with dead keys)",
    short: "EN",
    normal: concat!("1234567890-=", "qwertyuiop[]", "asdfghjkl;\u{301}\u{300}", "\\zxcvbnm,./", "<"),
    shift: concat!("!@#$%\u{302}&*()_+", "QWERTYUIOP{}", "ASDFGHJKL:\u{308}\u{303}", "|ZXCVBNM<>?", ">"),
    altgr: concat!("¡²³¤€¼½¾‘’¥×", "äåé®þüúíóö«»", "áßð     ø¶´ ", "¬æ ©  ñµç ¿", " "),
    altgr_shift: "",
};

pub const UK: Layout = Layout {
    code: "uk",
    name: "English (UK)",
    short: "EN",
    normal: concat!("1234567890-=", "qwertyuiop[]", "asdfghjkl;'`", "#zxcvbnm,./", "\\"),
    shift: concat!("!\"£$%^&*()_+", "QWERTYUIOP{}", "ASDFGHJKL:@¬", "~ZXCVBNM<>?", "|"),
    altgr: concat!("   €        ", "  é  ýúíó   ", "á          ¦", "           ", " "),
    altgr_shift: "",
};

pub const DVORAK: Layout = Layout {
    code: "dvorak",
    name: "English (Dvorak)",
    short: "EN",
    normal: concat!("1234567890[]", "',.pyfgcrl/=", "aoeuidhtns-`", "\\;qjkxbmwvz", "<"),
    shift: concat!("!@#$%^&*(){}", "\"<>PYFGCRL?+", "AOEUIDHTNS_~", "|:QJKXBMWVZ", ">"),
    altgr: "",
    altgr_shift: "",
};

pub const COLEMAK: Layout = Layout {
    code: "colemak",
    name: "English (Colemak)",
    short: "EN",
    normal: concat!("1234567890-=", "qwfpgjluy;[]", "arstdhneio'`", "\\zxcvbkm,./", "<"),
    shift: concat!("!@#$%^&*()_+", "QWFPGJLUY:{}", "ARSTDHNEIO\"~", "|ZXCVBKM<>?", ">"),
    altgr: "",
    altgr_shift: "",
};

pub const DE: Layout = Layout {
    code: "de",
    name: "German",
    short: "DE",
    normal: concat!("1234567890ß\u{301}", "qwertzuiopü+", "asdfghjklöä\u{302}", "#yxcvbnm,.-", "<"),
    shift: concat!("!\"§$%&/()=?\u{300}", "QWERTZUIOPÜ*", "ASDFGHJKLÖÄ°", "'YXCVBNM;:_", ">"),
    altgr: concat!(" ²³   {[]}\\ ", "@ €        ~", "            ", "       µ   ", "|"),
    altgr_shift: "",
};

pub const DE_NODEAD: Layout = Layout {
    code: "de-nodeadkeys",
    name: "German (no dead keys)",
    short: "DE",
    normal: concat!("1234567890ß´", "qwertzuiopü+", "asdfghjklöä^", "#yxcvbnm,.-", "<"),
    shift: concat!("!\"§$%&/()=?`", "QWERTZUIOPÜ*", "ASDFGHJKLÖÄ°", "'YXCVBNM;:_", ">"),
    altgr: concat!(" ²³   {[]}\\ ", "@ €        ~", "            ", "       µ   ", "|"),
    altgr_shift: "",
};

pub const CH_DE: Layout = Layout {
    code: "ch-de",
    name: "German (Switzerland)",
    short: "DE",
    normal: concat!("1234567890'\u{302}", "qwertzuiopü\u{308}", "asdfghjklöä§", "$yxcvbnm,.-", "<"),
    shift: concat!("+\"*ç%&/()=?\u{300}", "QWERTZUIOPè!", "ASDFGHJKLéà°", "£YXCVBNM;:_", ">"),
    altgr: concat!("¦@#°§¬|¢   \u{301}", "  €       []", "          { ", "}          ", "\\"),
    altgr_shift: "",
};

pub const NL: Layout = Layout {
    code: "nl",
    name: "Dutch",
    short: "NL",
    normal: concat!("1234567890/°", "qwertyuiop\u{308}*", "asdfghjkl+\u{301}@", "<zxcvbnm,.-", "<"),
    shift: concat!("!\"#$%&_()'?~", "QWERTYUIOP\u{302}|", "ASDFGHJKL±\u{300}§", ">ZXCVBNM;:=", ">"),
    altgr: concat!("¹²³¼½¾£{} \\¸", "  €         ", "            ", "           ", " "),
    altgr_shift: "",
};

/// The Polish programmer layout: US keys and Polish letters on AltGr.
pub const PL: Layout = Layout {
    code: "pl",
    name: "Polish",
    short: "PL",
    normal: US.normal,
    shift: US.shift,
    altgr: concat!("            ", "  ę     ó   ", "ąś      ł   ", " żźć  ń    ", " "),
    altgr_shift: "",
};
