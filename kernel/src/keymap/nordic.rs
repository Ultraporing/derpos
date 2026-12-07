//! Swedish, Norwegian, Danish and Finnish layouts.

use super::Layout;

pub const SE: Layout = Layout {
    code: "se",
    name: "Swedish",
    short: "SV",
    normal: concat!("1234567890+\u{301}", "qwertyuiopå\u{308}", "asdfghjklöä§", "'zxcvbnm,.-", "<"),
    shift: concat!("!\"#¤%&/()=?\u{300}", "QWERTYUIOPÅ\u{302}", "ASDFGHJKLÖÄ½", "*ZXCVBNM;:_", ">"),
    altgr: concat!(" @£$€ {[]}\\ ", "  €        ~", "            ", "       µ   ", "|"),
    altgr_shift: "",
};

pub const FI: Layout = Layout { code: "fi", name: "Finnish", short: "FI", ..SE };

pub const NO: Layout = Layout {
    code: "no",
    name: "Norwegian",
    short: "NO",
    normal: concat!("1234567890+\\", "qwertyuiopå\u{308}", "asdfghjkløæ|", "'zxcvbnm,.-", "<"),
    shift: concat!("!\"#¤%&/()=?\u{300}", "QWERTYUIOPÅ\u{302}", "ASDFGHJKLØÆ§", "*ZXCVBNM;:_", ">"),
    altgr: concat!(" @£$€ {[]} \u{301}", "  €        ~", "            ", "       µ   ", "|"),
    altgr_shift: "",
};

pub const DK: Layout = Layout {
    code: "dk",
    name: "Danish",
    short: "DA",
    normal: concat!("1234567890+\u{301}", "qwertyuiopå\u{308}", "asdfghjklæø½", "'zxcvbnm,.-", "<"),
    shift: concat!("!\"#¤%&/()=?\u{300}", "QWERTYUIOPÅ\u{302}", "ASDFGHJKLÆØ§", "*ZXCVBNM;:_", ">"),
    altgr: concat!(" @£$€ {[]} |", "  €        ~", "            ", "       µ   ", "|"),
    altgr_shift: "",
};
