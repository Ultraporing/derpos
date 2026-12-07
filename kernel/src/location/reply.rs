//! The answer: one flat JSON object of strings and nulls. Anything else (an error object, nesting, junk) is
//! refused as a whole. Only a two letter country code and a time zone name are taken from it.

use alloc::string::String;

#[derive(Default, PartialEq, Eq, Debug)]
pub struct Place {
    /// ISO 3166 code, two capital letters.
    pub country: Option<String>,
    /// IANA name; whether we know it is decided when it is applied.
    pub zone: Option<String>,
}

type Chars<'a> = core::iter::Peekable<core::str::Chars<'a>>;

fn skip_space(c: &mut Chars) {
    while c.next_if(|ch| ch.is_ascii_whitespace()).is_some() {}
}

fn expect(c: &mut Chars, want: char) -> Option<()> {
    skip_space(c);
    c.next_if_eq(&want).map(|_| ())
}

/// A string after its opening quote. Escaped characters are kept as they are: no value we use has one.
fn string(c: &mut Chars) -> Option<String> {
    let mut out = String::new();
    loop {
        match c.next()? {
            '"' => return Some(out),
            '\\' => out.push(c.next()?),
            ch if ch.is_control() => return None,
            ch => out.push(ch),
        }
    }
}

fn value(c: &mut Chars) -> Option<Option<String>> {
    skip_space(c);
    match c.next()? {
        '"' => string(c).map(Some),
        'n' => "ull".chars().try_for_each(|w| c.next_if_eq(&w).map(|_| ())).map(|()| None),
        _ => None,
    }
}

pub fn parse(body: &[u8]) -> Option<Place> {
    let mut c = core::str::from_utf8(body).ok()?.chars().peekable();
    let mut place = Place::default();
    expect(&mut c, '{')?;
    loop {
        expect(&mut c, '"')?;
        let key = string(&mut c)?;
        expect(&mut c, ':')?;
        let value = value(&mut c)?;
        match key.as_str() {
            "country_code" => {
                place.country = value.filter(|v| v.len() == 2 && v.bytes().all(|b| b.is_ascii_uppercase()))
            }
            "timezone" => place.zone = value.filter(|v| v.len() <= 64),
            _ => {}
        }
        if expect(&mut c, ',').is_none() {
            break;
        }
    }
    expect(&mut c, '}')?;
    skip_space(&mut c);
    c.next().is_none().then_some(place)
}

pub fn selftest() -> bool {
    let good = br#"{"country_code":"CH","region":"Z\u00fcrich","city":null,"timezone":"Europe\/Zurich"}"#;
    let want = Place { country: Some("CH".into()), zone: Some("Europe/Zurich".into()) };
    parse(good) == Some(want)
        && parse(br#"{"country_code":"d1","timezone":null}"#) == Some(Place::default())
        && [
            &br#"{"error":{"code":"x"}}"#[..],
            b"",
            b"{",
            br#"{"country_code":"DE""#,
            br#"{"a":1}"#,
            br#"{"a":"b"} x"#,
            b"<html>",
            &[0xFF],
        ]
        .iter()
        .all(|bad| parse(bad).is_none())
}
