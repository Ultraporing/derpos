//! A minimal DER reader for certificates and signatures. Input is untrusted:
//! every read is bounds checked and returns None on damage.

/// One element: its tag, its content, and what follows it.
pub fn read(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = data.split_first()?;
    if tag & 0x1F == 0x1F {
        return None; // long tag numbers are not used
    }
    let (&first, rest) = rest.split_first()?;
    let (length, rest) = if first < 0x80 {
        (first as usize, rest)
    } else {
        let count = (first & 0x7F) as usize;
        if count == 0 || count > 3 || rest.len() < count {
            return None;
        }
        (rest[..count].iter().fold(0usize, |n, &b| n << 8 | b as usize), &rest[count..])
    };
    if length > rest.len() {
        return None;
    }
    Some((tag, &rest[..length], &rest[length..]))
}

/// The content of the next element if it has this tag, and the rest.
pub fn expect(data: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    let (t, content, rest) = read(data)?;
    (t == tag).then_some((content, rest))
}

/// An INTEGER as unsigned big endian bytes (without the sign padding); None if negative.
pub fn unsigned(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let (content, rest) = expect(data, 0x02)?;
    if content.first()? & 0x80 != 0 {
        return None;
    }
    let start = content.iter().position(|&b| b != 0).unwrap_or(content.len() - 1);
    Some((&content[start..], rest))
}
