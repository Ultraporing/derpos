//! The account store `derpos.users`: one line `user=<name>:<rounds>:<salt hex>:<hash hex>` per account, at most one
//! line `duress=<rounds>:<salt hex>:<PIN hash hex>:<password hash hex>` (the opt-in duress credentials, see
//! `duress.rs`), comments with `#`. Only hashes are stored. The file comes from the boot volume, so it is read like
//! hostile input: size and line limits, strict syntax, and anything wrong refuses the whole file (the caller then
//! keeps the login locked instead of opening the system). Nothing here can panic.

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

/// The duress PIN and the duress password: one salt and one round count for both, so that checking a typed
/// credential against them costs one hash, the same as checking a password.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Duress {
    pub iterations: u32,
    pub salt: [u8; 16],
    pub pin: [u8; 32],
    pub password: [u8; 32],
}

/// The whole content of `derpos.users`.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Store {
    pub accounts: Vec<Account>,
    pub duress: Option<Duress>,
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

pub fn to_text(store: &Store) -> String {
    let mut out = String::from("# DerpOS accounts: password hashes only (PBKDF2-HMAC-SHA256). Written by `user`.\n");
    for a in &store.accounts {
        out += &format!("user={}:{}:{}:{}\n", a.name, a.iterations, hex(&a.salt), hex(&a.hash));
    }
    if let Some(d) = &store.duress {
        out += &format!("duress={}:{}:{}:{}\n", d.iterations, hex(&d.salt), hex(&d.pin), hex(&d.password));
    }
    out
}

fn rounds(text: &str) -> Option<u32> {
    let n: u32 = text.parse().ok()?;
    (MIN_ITERATIONS..=MAX_ITERATIONS).contains(&n).then_some(n)
}

fn parse_line(rest: &str) -> Option<Account> {
    let mut fields = rest.split(':');
    let name = fields.next().filter(|n| valid_name(n))?;
    let iterations = rounds(fields.next()?)?;
    let salt = unhex::<16>(fields.next()?)?;
    let hash = unhex::<32>(fields.next()?)?;
    if fields.next().is_some() {
        return None;
    }
    Some(Account { name: String::from(name), iterations, salt, hash })
}

fn parse_duress(rest: &str) -> Option<Duress> {
    let mut fields = rest.split(':');
    let iterations = rounds(fields.next()?)?;
    let salt = unhex::<16>(fields.next()?)?;
    let pin = unhex::<32>(fields.next()?)?;
    let password = unhex::<32>(fields.next()?)?;
    if fields.next().is_some() {
        return None;
    }
    Some(Duress { iterations, salt, pin, password })
}

/// Reads the text of a store. Any error refuses the whole file.
pub fn parse(data: &[u8]) -> Result<Store, &'static str> {
    if data.len() > MAX_BYTES {
        return Err("too large");
    }
    let text = core::str::from_utf8(data).map_err(|_| "not text")?;
    let mut store = Store::default();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if n >= MAX_LINES {
            return Err("too many lines");
        }
        if let Some(rest) = line.strip_prefix("duress=") {
            if store.duress.is_some() {
                return Err("two duress lines");
            }
            store.duress = Some(parse_duress(rest).ok_or("a line is not valid")?);
            continue;
        }
        if store.accounts.len() >= MAX_ACCOUNTS {
            return Err("too many accounts");
        }
        let account = line.strip_prefix("user=").and_then(parse_line).ok_or("a line is not valid")?;
        if store.accounts.iter().any(|a| a.name == account.name) {
            return Err("a name is used twice");
        }
        store.accounts.push(account);
    }
    if store.duress.is_some() && store.accounts.is_empty() {
        return Err("duress credentials without an account");
    }
    Ok(store)
}

/// Checks of the parser and the writer, for `selftest`.
pub fn selftest() -> bool {
    let sample = Account { name: String::from("alice"), iterations: MIN_ITERATIONS, salt: [7; 16], hash: [9; 32] };
    let duress = Duress { iterations: MIN_ITERATIONS, salt: [1; 16], pin: [2; 32], password: [3; 32] };
    let full = Store { accounts: alloc::vec![sample.clone()], duress: Some(duress) };
    let text = to_text(&Store { accounts: alloc::vec![sample.clone()], duress: None });
    let good = parse(text.as_bytes()).is_ok_and(|s| s.accounts == [sample.clone()] && s.duress.is_none());
    let full_text = to_text(&full);
    let duress_line = full_text.lines().nth(2).unwrap_or("");
    let line = text.lines().nth(1).unwrap_or("");
    let bad = |s: &str| parse(s.as_bytes()).is_err();
    // the most accounts and the duress line: what `to_text` writes must always be read back
    let mut most = full.clone();
    most.accounts = (0..MAX_ACCOUNTS)
        .map(|n| Account { name: format!("u{n}"), iterations: MIN_ITERATIONS, salt: [7; 16], hash: [9; 32] })
        .collect();
    let mut too_many = most.clone();
    too_many.accounts.push(Account { name: String::from("one-more"), ..sample.clone() });
    good && parse(full_text.as_bytes()).is_ok_and(|s| s == full)
        && parse(to_text(&most).as_bytes()).is_ok_and(|s| s == most)
        && bad(&to_text(&too_many))
        && parse(b"").is_ok_and(|s| s == Store::default())
        && bad(&line.replace(":10000:", ":9:"))
        && bad(&line.replace(":10000:", ":4000000000:"))
        && bad(&format!("{line}\n{line}\n"))
        && bad(&format!("{full_text}{duress_line}\n"))
        && bad(duress_line)
        && bad(&duress_line.replace("duress=10000:", "duress=9:"))
        && bad(&format!("{line}\n{duress_line}:00"))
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
