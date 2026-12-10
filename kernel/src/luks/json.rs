//! A strict, size-bounded JSON parser for the LUKS2 metadata, which comes from a foreign disk.
//!
//! Only what LUKS2 writes is accepted: objects, arrays, strings of printable ASCII (the escapes `\" \\ \/ \b \f
//! \n \r \t`, no `\u`), whole numbers without sign, fraction or exponent, true, false, null. Keys must not repeat.
//! Nesting, the number of values and the number of members are limited; after the value only whitespace and then
//! NUL bytes may follow. Nothing is recursive beyond `MAX_DEPTH`, nothing allocates more than the input's size.

use alloc::string::String;
use alloc::vec::Vec;

pub const MAX_DEPTH: usize = 12;
const MAX_VALUES: usize = 4096;
const MAX_MEMBERS: usize = 256;

#[derive(Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(u64),
    Text(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(members) => members.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn text(&self) -> Option<&str> {
        if let Value::Text(s) = self { Some(s) } else { None }
    }
    pub fn number(&self) -> Option<u64> {
        if let Value::Number(n) = self { Some(*n) } else { None }
    }
    pub fn members(&self) -> Option<&[(String, Value)]> {
        if let Value::Object(m) = self { Some(m) } else { None }
    }
    pub fn items(&self) -> Option<&[Value]> {
        if let Value::Array(a) = self { Some(a) } else { None }
    }
    /// The member `key`, which must exist.
    pub fn need(&self, key: &str) -> Result<&Value, &'static str> {
        self.get(key).ok_or("LUKS2: a needed field is missing in the metadata")
    }
    pub fn need_text(&self, key: &str) -> Result<&str, &'static str> {
        self.need(key)?.text().ok_or("LUKS2: a field of the metadata is not a string")
    }
    pub fn need_number(&self, key: &str) -> Result<u64, &'static str> {
        self.need(key)?.number().ok_or("LUKS2: a field of the metadata is not a number")
    }
    /// A 64-bit value, which LUKS2 writes as a string of decimal digits.
    pub fn need_big(&self, key: &str) -> Result<u64, &'static str> {
        decimal(self.need_text(key)?).ok_or("LUKS2: a size or offset in the metadata is not a number")
    }
}

/// Decimal digits without sign or leading zero, at most u64::MAX.
pub fn decimal(s: &str) -> Option<u64> {
    if s.is_empty() || s.len() > 20 || (s.len() > 1 && s.starts_with('0')) {
        return None;
    }
    s.bytes().try_fold(0u64, |n, c| {
        if c.is_ascii_digit() { n.checked_mul(10)?.checked_add(u64::from(c - b'0')) } else { None }
    })
}

/// Canonical base64 (standard alphabet, `=` padding, no whitespace, unused bits zero).
pub fn base64(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    if b.len() % 4 != 0 {
        return None;
    }
    let value = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    for (n, quad) in b.chunks_exact(4).enumerate() {
        let last = n + 1 == b.len() / 4;
        let pad = quad.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && !last) {
            return None;
        }
        let mut bits = 0u32;
        for &c in &quad[..4 - pad] {
            bits = bits << 6 | u32::from(value(c)?);
        }
        bits <<= 6 * pad as u32;
        let bytes = bits.to_be_bytes();
        let keep = 3 - pad;
        // the bits after the last byte must be zero, so that each value has one spelling
        if bits & (0xFF_FFFF >> (8 * keep)) != 0 {
            return None;
        }
        out.extend_from_slice(&bytes[1..1 + keep]);
    }
    Some(out)
}

struct Parser<'a> {
    b: &'a [u8],
    at: usize,
    values: usize,
}

type R<T> = Result<T, &'static str>;
const BAD: &str = "LUKS2: the metadata is not valid JSON";

impl Parser<'_> {
    fn space(&mut self) {
        while self.b.get(self.at).is_some_and(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }
    fn eat(&mut self, c: u8) -> bool {
        self.space();
        let hit = self.b.get(self.at) == Some(&c);
        self.at += usize::from(hit);
        hit
    }
    fn word(&mut self, w: &[u8], v: Value) -> R<Value> {
        if self.b.get(self.at..self.at + w.len()) != Some(w) {
            return Err(BAD);
        }
        self.at += w.len();
        Ok(v)
    }
    fn string(&mut self) -> R<String> {
        if !self.eat(b'"') {
            return Err(BAD);
        }
        let mut s = String::new();
        loop {
            let c = *self.b.get(self.at).ok_or(BAD)?;
            self.at += 1;
            match c {
                b'"' => return Ok(s),
                b'\\' => {
                    let e = *self.b.get(self.at).ok_or(BAD)?;
                    self.at += 1;
                    s.push(match e {
                        b'"' | b'\\' | b'/' => e as char,
                        b'b' => '\x08',
                        b'f' => '\x0c',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        _ => return Err(BAD),
                    });
                }
                0x20..=0x7E => s.push(c as char),
                _ => return Err(BAD),
            }
        }
    }
    fn number(&mut self) -> R<Value> {
        let start = self.at;
        while self.b.get(self.at).is_some_and(u8::is_ascii_digit) {
            self.at += 1;
        }
        let digits = core::str::from_utf8(&self.b[start..self.at]).map_err(|_| BAD)?;
        decimal(digits).map(Value::Number).ok_or(BAD)
    }
    fn value(&mut self, depth: usize) -> R<Value> {
        self.values += 1;
        if depth > MAX_DEPTH || self.values > MAX_VALUES {
            return Err("LUKS2: the metadata is nested too deeply or too big");
        }
        self.space();
        match *self.b.get(self.at).ok_or(BAD)? {
            b'{' => {
                self.at += 1;
                let mut members: Vec<(String, Value)> = Vec::new();
                if self.eat(b'}') {
                    return Ok(Value::Object(members));
                }
                loop {
                    let key = self.string()?;
                    if members.iter().any(|(k, _)| *k == key) || members.len() >= MAX_MEMBERS {
                        return Err("LUKS2: a key repeats in the metadata, or there are too many");
                    }
                    if !self.eat(b':') {
                        return Err(BAD);
                    }
                    members.push((key, self.value(depth + 1)?));
                    if self.eat(b'}') {
                        return Ok(Value::Object(members));
                    }
                    if !self.eat(b',') {
                        return Err(BAD);
                    }
                }
            }
            b'[' => {
                self.at += 1;
                let mut items = Vec::new();
                if self.eat(b']') {
                    return Ok(Value::Array(items));
                }
                loop {
                    if items.len() >= MAX_MEMBERS {
                        return Err("LUKS2: an array in the metadata is too long");
                    }
                    items.push(self.value(depth + 1)?);
                    if self.eat(b']') {
                        return Ok(Value::Array(items));
                    }
                    if !self.eat(b',') {
                        return Err(BAD);
                    }
                }
            }
            b'"' => self.string().map(Value::Text),
            b't' => self.word(b"true", Value::Bool(true)),
            b'f' => self.word(b"false", Value::Bool(false)),
            b'n' => self.word(b"null", Value::Null),
            b'0'..=b'9' => self.number(),
            _ => Err(BAD),
        }
    }
}

/// Parses the JSON area: one object, then optional whitespace, then only NUL bytes to the end.
pub fn parse(area: &[u8]) -> R<Value> {
    let mut p = Parser { b: area, at: 0, values: 0 };
    let v = p.value(0)?;
    p.space();
    if !matches!(v, Value::Object(_)) || area[p.at..].iter().any(|&c| c != 0) {
        return Err(BAD);
    }
    Ok(v)
}

const SAMPLE: &[u8] = concat!(
    r#"{"keyslots":{"0":{"type":"luks2","key_size":64,"af":{"type":"luks1","stripes":4000},"#,
    r#""kdf":{"salt":"psKnCvCDMIwGCSyITVfZ9wwmLcGmQb30Muns2mQKrGg="}}},"tokens":{},"#,
    r#""list":["0",true,false,null],"s":"a\/b\n","config":{"json_size":"12288"}}"#
)
.as_bytes();

/// The sample parses; each of the forbidden forms is refused; no damaged byte or truncation panics.
pub fn selftest() -> bool {
    let good = parse(SAMPLE).is_ok_and(|v| {
        v.get("config").is_some_and(|c| c.need_big("json_size") == Ok(12288))
            && v.get("s").and_then(Value::text) == Some("a/b\n")
            && v.get("keyslots").and_then(|k| k.get("0")).is_some_and(|s| s.need_number("key_size") == Ok(64))
    });
    let mut padded = SAMPLE.to_vec();
    padded.extend_from_slice(b"\n\0\0\0");
    let refused = [
        &br#"{"a":1,"a":2}"#[..],
        br#"{"a":01}"#,
        br#"{"a":1.5}"#,
        br#"{"a":-1}"#,
        br#"{"a":1e3}"#,
        b"{\"a\":\"\\u0041\"}",
        br#"{"a":18446744073709551616}"#,
        br#"{"a":1,}"#,
        br#"{"a":1} x"#,
        b"{\"a\":1}\0x",
        b"[1]",
        b"{\"a\":\"\xc3\xa4\"}",
        &[b'['; 40],
    ]
    .iter()
    .all(|bad| parse(bad).is_err());
    let deep: Vec<u8> = b"{\"a\":".repeat(20).into_iter().chain(b"1".iter().copied()).chain([b'}'; 20]).collect();
    let mut survived = true;
    for at in 0..SAMPLE.len() {
        let mut bad = SAMPLE.to_vec();
        bad[at] ^= 0x20;
        let _ = parse(&bad);
        survived &= parse(&SAMPLE[..at]).is_err();
    }
    let b64 = base64("psKnCvCDMIwGCSyITVfZ9wwmLcGmQb30Muns2mQKrGg=").is_some_and(|d| d.len() == 32 && d[0] == 0xa6)
        && base64("YQ==") == Some(alloc::vec![b'a'])
        && base64("YR==").is_none()
        && base64("Y===").is_none()
        && base64("YQ=a").is_none()
        && base64("YQ").is_none();
    good && parse(&padded).is_ok()
        && refused
        && parse(&deep).is_err()
        && survived
        && b64
        && decimal("0") == Some(0)
        && decimal("00").is_none()
}
