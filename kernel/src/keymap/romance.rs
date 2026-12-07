//! French, Spanish, Italian and Brazilian Portuguese layouts.

use super::Layout;

pub const FR: Layout = Layout {
    code: "fr",
    name: "French (AZERTY)",
    short: "FR",
    normal: concat!("&é\"'(-è_çà)=", "azertyuiop\u{302}$", "qsdfghjklmù²", "*wxcvbn,;:!", "<"),
    shift: concat!("1234567890°+", "AZERTYUIOP\u{308}£", "QSDFGHJKLM%³", "µWXCVBN?./§", ">"),
    altgr: concat!(" ~#{[|`\\^@]}", "  €        ¤", "            ", "           ", " "),
    altgr_shift: "",
};

pub const ES: Layout = Layout {
    code: "es",
    name: "Spanish",
    short: "ES",
    normal: concat!("1234567890'¡", "qwertyuiop\u{300}+", "asdfghjklñ\u{301}º", "çzxcvbnm,.-", "<"),
    shift: concat!("!\"·$%&/()=?¿", "QWERTYUIOP\u{302}*", "ASDFGHJKLÑ\u{308}ª", "ÇZXCVBNM;:_", ">"),
    altgr: concat!("|@#~€¬      ", "  €       []", "          {\\", "}          ", " "),
    altgr_shift: "",
};

pub const IT: Layout = Layout {
    code: "it",
    name: "Italian",
    short: "IT",
    normal: concat!("1234567890'ì", "qwertyuiopè+", "asdfghjklòà\\", "ùzxcvbnm,.-", "<"),
    shift: concat!("!\"£$%&/()=?^", "QWERTYUIOPé*", "ASDFGHJKLç°|", "§ZXCVBNM;:_", ">"),
    altgr: concat!("      {[]}  ", "  €       []", "         @# ", "           ", " "),
    altgr_shift: "",
};

pub const PT_BR: Layout = Layout {
    code: "pt-br",
    name: "Portuguese (Brazil, ABNT2)",
    short: "PT",
    normal: concat!("1234567890-=", "qwertyuiop\u{301}[", "asdfghjklç\u{303}'", "]zxcvbnm,.;", "\\"),
    shift: concat!("!@#$%\u{308}&*()_+", "QWERTYUIOP\u{300}{", "ASDFGHJKLÇ\u{302}\"", "}ZXCVBNM<>:", "|"),
    altgr: concat!("¹²³£¢¬      ", "/?€        ª", "            ", "º          ", "°"),
    altgr_shift: "",
};
