//! Dead keys: an accent followed by a letter gives the accented letter (á, è, ô, ñ, ü ...).

/// Pairs of (letter, accented letter) for each combining mark.
const GRAVE: &str = "aàeèiìoòuùAÀEÈIÌOÒUÙ";
const ACUTE: &str = "aáeéiíoóuúyýAÁEÉIÍOÓUÚYÝcćCĆnńNŃsśSŚzźZŹ";
const CIRCUMFLEX: &str = "aâeêiîoôuûAÂEÊIÎOÔUÛ";
const TILDE: &str = "aãnñoõAÃNÑOÕ";
const DIAERESIS: &str = "aäeëiïoöuüyÿAÄEËIÏOÖUÜYŸ";

/// The accent as a character of its own, typed for dead key + space.
pub fn spacing(dead: char) -> char {
    match dead {
        '\u{300}' => '`',
        '\u{301}' => '´',
        '\u{302}' => '^',
        '\u{303}' => '~',
        '\u{308}' => '¨',
        other => other,
    }
}

/// The letter `base` with the accent of the dead key, `None` if there is no such letter in the table.
pub fn compose(dead: char, base: char) -> Option<char> {
    let table = match dead {
        '\u{300}' => GRAVE,
        '\u{301}' => ACUTE,
        '\u{302}' => CIRCUMFLEX,
        '\u{303}' => TILDE,
        '\u{308}' => DIAERESIS,
        _ => return None,
    };
    let mut chars = table.chars();
    while let (Some(from), Some(to)) = (chars.next(), chars.next()) {
        if from == base {
            return Some(to);
        }
    }
    None
}
