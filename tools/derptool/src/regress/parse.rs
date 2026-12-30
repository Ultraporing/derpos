//! parse

use super::*;

/// The source name and the number N of every "vector 0x.. <name>: N interrupts" line of `irq` (the name may be
/// empty).
pub fn vector_lines(text: &str) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("vector 0x") else { continue };
        let hex = rest.chars().take_while(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()).count();
        let Some((name, count)) = rest[hex..].split_once(": ") else { continue };
        let digits: String = count.chars().take_while(|c| c.is_ascii_digit()).collect();
        if hex > 0 && !digits.is_empty() && count[digits.len()..].starts_with(" interrupts") {
            if let Ok(n) = digits.parse() {
                out.push((name.trim().to_string(), n));
            }
        }
    }
    out
}

/// The numbers N of every "vector 0x..: N interrupts".
pub fn vector_counts(text: &str) -> Vec<u64> {
    vector_lines(text).into_iter().map(|(_, n)| n).collect()
}

/// The interrupts counted for the source called `name` (summed over its vectors).
pub fn named_count(text: &str, name: &str) -> u64 {
    vector_lines(text).into_iter().filter(|(n, _)| n == name).map(|(_, c)| c).sum()
}

/// "YYYY-MM-DD HH:MM:SS UTC" -> seconds since the epoch.
pub fn find_utc(text: &str) -> Option<f64> {
    for (i, _) in text.match_indices(" UTC") {
        if i < 19 || !text.is_char_boundary(i - 19) {
            continue;
        }
        let t = &text[i - 19..i];
        let b = t.as_bytes();
        let shape = b"dddd-dd-dd dd:dd:dd";
        if b.len() == 19 && b.iter().zip(shape).all(|(c, s)| if *s == b'd' { c.is_ascii_digit() } else { c == s }) {
            let n = |a: usize, z: usize| t[a..z].parse::<i64>().unwrap();
            return Some(timegm(n(0, 4), n(5, 7), n(8, 10), n(11, 13), n(14, 16), n(17, 19)));
        }
    }
    None
}

/// The bytes of the hexdump lines of `peek`.
pub fn hexbytes(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for line in text.split('\n') {
        let b = line.as_bytes();
        if b.len() >= 10 && b[..8].iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) && &b[8..10] == b"  " {
            let part: String = line.chars().skip(10).take(48).filter(|c| *c != ' ').collect();
            let hb = part.as_bytes();
            let mut i = 0;
            while i + 1 < hb.len() {
                if let Ok(v) = u8::from_str_radix(&part[i..i + 2], 16) {
                    out.push(v);
                }
                i += 2;
            }
        }
    }
    out
}

/// (frequency, seconds, peak) of what was recorded, or None.
pub fn measure(path: &Path) -> Option<(f64, f64, i32)> {
    let d = fs::read(path).ok()?;
    if d.len() < 44 {
        return None;
    }
    let rate = u32_at(&d, 24) as f64;
    let n = (d.len() - 44) / 4;
    let left: Vec<i32> = (0..n).map(|i| i16::from_le_bytes([d[44 + i * 4], d[45 + i * 4]]) as i32).collect();
    let loud: Vec<usize> = left.iter().enumerate().filter(|(_, v)| v.abs() > 200).map(|(i, _)| i).collect();
    if loud.len() < 100 {
        return None;
    }
    let seg = &left[loud[0]..=loud[loud.len() - 1]];
    let crossings = seg.windows(2).filter(|w| (w[0] < 0) != (w[1] < 0)).count() as f64;
    let secs = seg.len() as f64 / rate;
    Some((crossings / 2.0 / secs, secs, left.iter().map(|v| v.abs()).max().unwrap_or(0)))
}

/// Each sound of a recording, in order, as (Hz, seconds, peak): sounds are parted by 30 ms of silence.
pub fn measure_each(path: &Path) -> Vec<(f64, f64, i32)> {
    let Ok(d) = fs::read(path) else { return Vec::new() };
    if d.len() < 44 {
        return Vec::new();
    }
    let rate = u32_at(&d, 24) as f64;
    let left: Vec<i32> = d[44..].chunks_exact(4).map(|c| i16::from_le_bytes([c[0], c[1]]) as i32).collect();
    let gap = (rate * 0.03) as usize;
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for (i, _) in left.iter().enumerate().filter(|(_, v)| v.abs() > 200) {
        match spans.last_mut() {
            Some((_, end)) if i - *end <= gap => *end = i,
            _ => spans.push((i, i)),
        }
    }
    let sound = |&(start, end): &(usize, usize)| {
        let seg = &left[start..=end];
        let crossings = seg.windows(2).filter(|w| (w[0] < 0) != (w[1] < 0)).count() as f64;
        let secs = seg.len() as f64 / rate;
        (crossings / 2.0 / secs, secs, seg.iter().map(|v| v.abs()).max().unwrap_or(0))
    };
    spans.iter().map(sound).collect()
}

/// Like `measure`, but only the first sound: it ends at the first silence of 30 ms (a stopped stream may repeat what
/// is left in the controller's buffers, which is not what is being tested).
pub fn measure_first(path: &Path) -> Option<(f64, f64, i32)> {
    let d = fs::read(path).ok()?;
    if d.len() < 44 {
        return None;
    }
    let rate = u32_at(&d, 24) as f64;
    let n = (d.len() - 44) / 4;
    let left: Vec<i32> = (0..n).map(|i| i16::from_le_bytes([d[44 + i * 4], d[45 + i * 4]]) as i32).collect();
    let start = left.iter().position(|v| v.abs() > 200)?;
    let gap = (rate * 0.03) as usize;
    let mut end = start;
    let mut quiet = 0;
    for (i, v) in left.iter().enumerate().skip(start) {
        if v.abs() > 200 {
            end = i;
            quiet = 0;
        } else {
            quiet += 1;
            if quiet > gap {
                break;
            }
        }
    }
    let seg = &left[start..=end];
    let crossings = seg.windows(2).filter(|w| (w[0] < 0) != (w[1] < 0)).count() as f64;
    let secs = seg.len() as f64 / rate;
    Some((crossings / 2.0 / secs, secs, left.iter().map(|v| v.abs()).max().unwrap_or(0)))
}
