//! The `[Volumes]` section of `derpos.conf`: one line per alias, `<key> = <name>`. The key is the volume's GPT
//! partition GUID (`gpt-...`) or the serial of its file system (`fs-...`), never `dXpY`, which changes with the
//! port a disk is on. The file can be edited by hand, so every line is checked again when it is read: a bad key, a
//! bad name or a repeated one is reported and ignored. The section is always written as a whole from the current
//! aliases, so an alias that was removed does not come back.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const SECTION: &str = "Volumes";
/// More aliases are refused (the file stays small).
pub const MAX_ALIASES: usize = 32;
/// The longest alias, in characters.
pub const MAX_NAME: usize = 32;

/// Is this `dXpY`, the id of a volume?
pub fn is_id(name: &str) -> bool {
    let number = |s: &str| !s.is_empty() && s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit());
    let lower = name.to_ascii_lowercase();
    lower.strip_prefix('d').and_then(|r| r.split_once('p')).is_some_and(|(d, p)| number(d) && number(p))
}

/// Can this be an alias? Letters, digits, space, `_`, `.` and `-`, at most 32, not an id or a default name, no
/// leading `-` (it would read as an option), no space at either end.
pub fn check_name(name: &str) -> Result<(), &'static str> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '.' | '-');
    if name.is_empty() || name.chars().count() > MAX_NAME {
        return Err("an alias has 1 to 32 characters");
    }
    if !name.chars().all(allowed) || name.starts_with(['-', ' ']) || name.ends_with(' ') || name.contains("  ") {
        return Err("an alias may use letters A-Z, digits, space, _ . and - (not first, no double spaces)");
    }
    if name.chars().all(|c| c == '.') {
        return Err("an alias cannot be only dots");
    }
    if is_id(name) || name.eq_ignore_ascii_case("DBoot") || name.eq_ignore_ascii_case("DSystem") {
        return Err("an alias cannot look like a volume id (d1p2) or be DBoot or DSystem");
    }
    Ok(())
}

/// Is this a key that DerpOS writes? `gpt-` or `fs-`, then lower case letters, digits and `-`.
pub fn check_key(key: &str) -> bool {
    let rest = key.strip_prefix("gpt-").or_else(|| key.strip_prefix("fs-")).unwrap_or("");
    (4..=64).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Adds one line of the section to `list`; the reason if it is refused.
pub fn read_line(list: &mut Vec<(String, String)>, key: &str, name: &str) -> Result<(), &'static str> {
    if !check_key(key) {
        return Err("not a volume key (gpt-... or fs-...)");
    }
    check_name(name)?;
    if list.len() >= MAX_ALIASES {
        return Err("too many aliases");
    }
    if list.iter().any(|(k, n)| k == key || n.eq_ignore_ascii_case(name)) {
        return Err("the volume or the alias is named twice");
    }
    list.push((String::from(key), String::from(name)));
    Ok(())
}

/// The section as text (nothing if there are no aliases).
pub fn section_text(list: &[(String, String)]) -> String {
    if list.is_empty() {
        return String::new();
    }
    let mut out = format!("\n[{SECTION}]\n");
    for (key, name) in list {
        out += &format!("{key} = {name}\n");
    }
    out
}

/// Checks of the rules, for `selftest`.
pub fn selftest() -> bool {
    let mut list = Vec::new();
    check_name("Games").is_ok()
        && check_name("My Disk_2.old-x").is_ok()
        && check_name("d1p2").is_err()
        && check_name("dboot").is_err()
        && check_name("a/b").is_err()
        && check_name("-w").is_err()
        && check_name("x\u{202E}y").is_err()
        && check_name("..").is_err()
        && check_name(&"x".repeat(33)).is_err()
        && read_line(&mut list, "gpt-0123abcd-0000", "Games").is_ok()
        && read_line(&mut list, "fs-fat-1234abcd", "games").is_err()
        && read_line(&mut list, "d0p1", "Other").is_err()
        && read_line(&mut list, "fs-fat-1234abcd", "Other").is_ok()
        && section_text(&list) == "\n[Volumes]\ngpt-0123abcd-0000 = Games\nfs-fat-1234abcd = Other\n"
}
