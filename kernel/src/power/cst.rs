//! The C-states the firmware describes: `_CST` packages in the DSDT and SSDTs, as far as they are written out
//! (a name or a method that only returns the package), which is how the common firmware has them. The tables are
//! foreign input: everything is bounded and checked, and anything unexpected ends that package.

/// How a state is entered.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Entry {
    /// MWAIT with this hint.
    Mwait(u32),
    /// Reading this I/O port.
    Port(u16),
    Halt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cst {
    /// 1, 2 or 3.
    pub kind: u8,
    pub entry: Entry,
    pub latency_us: u32,
}

pub const MAX_STATES: usize = 8;

/// PkgLength: the length (which counts its own bytes) and how many bytes it takes.
fn package_length(aml: &[u8]) -> Option<(usize, usize)> {
    let first = *aml.first()?;
    let extra = (first >> 6) as usize;
    if extra == 0 {
        return Some(((first & 0x3F) as usize, 1));
    }
    let mut length = (first & 0x0F) as usize;
    for i in 0..extra {
        length |= (*aml.get(1 + i)? as usize) << (4 + 8 * i);
    }
    Some((length, 1 + extra))
}

/// The body of a package starting at `aml` (after its PackageOp): element count and the elements.
fn package(aml: &[u8]) -> Option<(u8, &[u8], usize)> {
    let (length, used) = package_length(aml)?;
    let body = aml.get(used..length)?;
    Some((*body.first()?, &body[1..], length))
}

fn integer(aml: &[u8]) -> Option<(u32, &[u8])> {
    let (value, size) = match *aml.first()? {
        0x00 => (0, 1),
        0x01 => (1, 1),
        0x0A => (u32::from(*aml.get(1)?), 2),
        0x0B => (u32::from(u16::from_le_bytes(aml.get(1..3)?.try_into().ok()?)), 3),
        0x0C => (u32::from_le_bytes(aml.get(1..5)?.try_into().ok()?), 5),
        _ => return None,
    };
    Some((value, aml.get(size..)?))
}

/// `Buffer () { Register (...) }`: how to enter the state, and what follows the buffer.
fn register(aml: &[u8]) -> Option<(Option<Entry>, &[u8])> {
    let (&op, rest) = aml.split_first()?;
    if op != 0x11 {
        return None;
    }
    let (length, used) = package_length(rest)?;
    let body = rest.get(used..length)?;
    let (_, data) = integer(body)?;
    // the generic register descriptor: tag 0x82, length 12
    if data.len() < 15 || data[..3] != [0x82, 0x0C, 0x00] {
        return None;
    }
    let (space, width, offset) = (data[3], data[4], data[5]);
    let address = u64::from_le_bytes(data[7..15].try_into().ok()?);
    let entry = match space {
        // functional fixed hardware of Intel's kind (Linux' cstate.c): class 2 is MWAIT with the hint in the
        // address, anything else (class 1) is HLT
        0x7F if width != 0 && offset == 2 => u32::try_from(address).ok().map(Entry::Mwait),
        0x7F => Some(Entry::Halt),
        1 => u16::try_from(address).ok().filter(|&p| p > 0xFF).map(Entry::Port),
        _ => None,
    };
    Some((entry, rest.get(length..)?))
}

/// `Package () { count, Package () { register, type, latency, power }, ... }` after its PackageOp.
fn states(aml: &[u8]) -> Option<([Option<Cst>; MAX_STATES], usize)> {
    let (elements, body, _) = package(aml)?;
    let (count, mut rest) = integer(body)?;
    let count = count as usize;
    if count == 0 || count > MAX_STATES || elements as usize != count + 1 {
        return None;
    }
    let mut found = [None; MAX_STATES];
    let mut used = 0;
    for _ in 0..count {
        let (&op, after) = rest.split_first()?;
        if op != 0x12 {
            return None;
        }
        let (fields, state, length) = package(after)?;
        if fields != 4 {
            return None;
        }
        let (entry, state) = register(state)?;
        let (kind, state) = integer(state)?;
        let (latency_us, _) = integer(state)?;
        if let Some(entry) = entry
            && (1..=3).contains(&kind)
        {
            found[used] = Some(Cst { kind: kind as u8, entry, latency_us });
            used += 1;
        }
        rest = after.get(length..)?;
    }
    (used > 0).then_some((found, used))
}

/// The first well formed `_CST` package of a definition block (without its header).
pub fn find(aml: &[u8]) -> Option<([Option<Cst>; MAX_STATES], usize)> {
    aml.windows(4).enumerate().filter(|(_, w)| w == b"_CST").find_map(|(at, _)| {
        let after = &aml[at + 4..];
        let named = aml[..at].ends_with(&[0x08]) || aml[..at].ends_with(&[0x08, b'\\']);
        if named {
            return states(after.strip_prefix(&[0x12])?);
        }
        // a method: `Method (_CST, 0) { Return (Package () {...}) }`, flags byte before the return
        states(after.strip_prefix(&[after.first().copied()?, 0xA4, 0x12])?)
    })
}
