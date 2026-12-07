//! The account store `derpos.users`: one line `user=<name>:<rounds>:<salt hex>:<hash hex>` per account, comments with
//! `#`. Only hashes are stored. The file comes from the boot volume, so it is read like hostile input: size and
//! line limits, strict syntax, and anything wrong refuses the whole file (the caller then keeps the login locked
//! instead of opening the system). Nothing here can panic.

use super::hash::{MAX_ITERATIONS, MIN_ITERATIONS};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const FILE_NAME: &str = "derpos.users";
pub const MAX_BYTES: usize = 8192;
pub const MAX_ACCOUNTS: usize = 16;
pub const MAX_NAME: usize = 32;
const MAX_LINES: usize = 64;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Account {
    pub name: String,
    pub iterations: u32,
    pub salt: [u8; 16],
    pub hash: [u8; 32],
}

/// A user name: 1 to 32 letters, digits, `_`, `-` or `.`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != N * 2 || !text.is_ascii() {
        return None;
    }
    let mut out = [0u8; N];
    for (byte, pair) in out.iter_mut().zip(text.as_bytes().chunks(2)) {
        *byte = u8::from_str_radix(core::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(out)
}

pub fn to_text(accounts: &[Account]) -> String {
    let mut out = String::from("# DerpOS accounts: password hashes only (PBKDF2-HMAC-SHA256). Written by `user`.\n");
    for a in accounts {
        out += &format!("user={}:{}:{}:{}\n", a.name, a.iterations, hex(&a.salt), hex(&a.hash));
    }
    out
}

fn parse_line(rest: &str) -> Option<Account> {
    let mut fields = rest.split(':');
    let name = fields.next().filter(|n| valid_name(n))?;
    let iterations: u32 = fields.next()?.parse().ok()?;
    let salt = unhex::<16>(fields.next()?)?;
    let hash = unhex::<32>(fields.next()?)?;
    if fields.next().is_some() || !(MIN_ITERATIONS..=MAX_ITERATIONS).contains(&iterations) {
        return None;
    }
    Some(Account { name: String::from(name), iterations, salt, hash })
}

/// Reads the text of a store. Any error refuses the whole file.
pub fn parse(data: &[u8]) -> Result<Vec<Account>, &'static str> {
    if data.len() > MAX_BYTES {
        return Err("too large");
    }
    let text = core::str::from_utf8(data).map_err(|_| "not text")?;
    let mut accounts: Vec<Account> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if n >= MAX_LINES || accounts.len() >= MAX_ACCOUNTS {
            return Err("too many lines");
        }
        let account = line.strip_prefix("user=").and_then(parse_line).ok_or("a line is not valid")?;
        if accounts.iter().any(|a| a.name == account.name) {
            return Err("a name is used twice");
        }
        accounts.push(account);
    }
    Ok(accounts)
}

/// Checks of the parser and the writer, for `selftest`.
pub fn selftest() -> bool {
    let sample = Account { name: String::from("alice"), iterations: MIN_ITERATIONS, salt: [7; 16], hash: [9; 32] };
    let text = to_text(core::slice::from_ref(&sample));
    let good = parse(text.as_bytes()).is_ok_and(|v| v == [sample.clone()]);
    let line = text.lines().nth(1).unwrap_or("");
    let bad = |s: &str| parse(s.as_bytes()).is_err();
    good && parse(b"").is_ok_and(|v| v.is_empty())
        && bad(&line.replace(":10000:", ":9:"))
        && bad(&line.replace(":10000:", ":4000000000:"))
        && bad(&format!("{line}\n{line}\n"))
        && bad("user=alice")
        && bad("user=:10000::")
        && bad("user=a b:10000:00:00")
        && bad("garbage")
        && bad(&line.replace("user=alice", "user=\u{e9}"))
        && parse(&[0xFF, 0xFE]).is_err()
        && parse(&alloc::vec![b'#'; MAX_BYTES + 1]).is_err()
        && valid_name("a.b-c_9")
        && !valid_name("")
        && !valid_name("x:y")
}
