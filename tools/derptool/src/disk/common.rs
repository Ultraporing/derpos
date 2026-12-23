//! Shared helpers of the disk tools: checksums, little-endian writers, UUIDs, GPT/MBR pieces, Python-style reprs.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::atomic::{AtomicU64, Ordering};

pub type R<T> = Result<T, String>;

pub fn io<T>(r: std::io::Result<T>) -> R<T> {
    r.map_err(|e| e.to_string())
}

const fn make_table(poly: u32) -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ poly } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}
static CRC32_T: [u32; 256] = make_table(0xEDB8_8320);
static CRC32C_T: [u32; 256] = make_table(0x82F6_3B78);

/// CRC-32 (IEEE, as zlib.crc32).
pub fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c = CRC32_T[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

/// CRC-32C (Castagnoli).
pub fn crc32c(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c = CRC32C_T[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

// little-endian writers at an offset
pub fn p16(b: &mut [u8], off: usize, v: u16) {
    b[off..off + 2].copy_from_slice(&v.to_le_bytes());
}
pub fn p32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}
pub fn p64(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_le_bytes());
}
pub fn put(b: &mut [u8], off: usize, data: &[u8]) {
    b[off..off + data.len()].copy_from_slice(data);
}
// little-endian readers
pub fn g16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes(b[off..off + 2].try_into().unwrap())
}
pub fn g32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}
pub fn g64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}

/// A UUID in RFC 4122 byte order (Python's `uuid.bytes`).
#[derive(Clone, Copy)]
pub struct Uuid(pub [u8; 16]);

impl Uuid {
    pub fn parse(s: &str) -> Uuid {
        let hex: Vec<u8> = s.bytes().filter(|&c| c != b'-').collect();
        assert_eq!(hex.len(), 32);
        let mut b = [0u8; 16];
        for i in 0..16 {
            b[i] = u8::from_str_radix(std::str::from_utf8(&hex[i * 2..i * 2 + 2]).unwrap(), 16).unwrap();
        }
        Uuid(b)
    }
    /// Mixed-endian form used by GPT (Python's `uuid.bytes_le`).
    pub fn bytes_le(&self) -> [u8; 16] {
        let b = self.0;
        [b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]]
    }
}

static FIXED_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A random version 4 UUID. With the environment variable DERPTOOL_FIXED_UUIDS set, the n-th UUID
/// is simply the number n (Python: `uuid.UUID(int=n)`), so images can be compared byte for byte.
pub fn uuid4() -> Uuid {
    if std::env::var_os("DERPTOOL_FIXED_UUIDS").is_some() {
        let n = FIXED_COUNTER.fetch_add(1, Ordering::SeqCst) + 1;
        return Uuid((n as u128).to_be_bytes());
    }
    let rs = RandomState::new();
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let a = rs.hash_one((t, 1u8));
    let b = RandomState::new().hash_one((t, 2u8, a));
    let mut x = [0u8; 16];
    x[..8].copy_from_slice(&a.to_le_bytes());
    x[8..].copy_from_slice(&b.to_le_bytes());
    x[6] = (x[6] & 0x0F) | 0x40;
    x[8] = (x[8] & 0x3F) | 0x80;
    Uuid(x)
}

pub const GPT_ESP: &str = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B";
pub const GPT_BASIC: &str = "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7";
pub const GPT_LINUX: &str = "0FC63DAF-8483-4772-8E79-3D69D8477DE4";
pub const GPT_DERPFS: &str = "2B19E5D2-438F-4091-BCD7-4EAB682C685D";

/// A 92-byte GPT header (CRC filled in) as a zero-padded `sector` bytes block.
pub struct GptHeader {
    pub current: u64,
    pub backup: u64,
    pub first_usable: u64,
    pub last_usable: u64,
    pub disk_guid: [u8; 16],
    pub table_lba: u64,
    pub entries_crc: u32,
}

impl GptHeader {
    pub fn bytes(&self) -> [u8; 92] {
        let mut h = [0u8; 92];
        h[..8].copy_from_slice(b"EFI PART");
        p32(&mut h, 8, 0x10000);
        p32(&mut h, 12, 92);
        p64(&mut h, 24, self.current);
        p64(&mut h, 32, self.backup);
        p64(&mut h, 40, self.first_usable);
        p64(&mut h, 48, self.last_usable);
        h[56..72].copy_from_slice(&self.disk_guid);
        p64(&mut h, 72, self.table_lba);
        p32(&mut h, 80, 128);
        p32(&mut h, 84, 128);
        p32(&mut h, 88, self.entries_crc);
        let c = crc32(&h);
        p32(&mut h, 16, c);
        h
    }
}

/// Protective MBR entry 0 (type 0xEE, CHS start 0/0/2 end ff/ff/ff, LBA 1) into a 512-byte sector.
pub fn protective_mbr(sector: &mut [u8], size_sectors: u32) {
    let e = &mut sector[446..462];
    e[0] = 0;
    e[1..4].copy_from_slice(&[0, 2, 0]);
    e[4] = 0xEE;
    e[5..8].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
    e[8..12].copy_from_slice(&1u32.to_le_bytes());
    e[12..16].copy_from_slice(&size_sectors.to_le_bytes());
    sector[510] = 0x55;
    sector[511] = 0xAA;
}

/// Python's repr() of a bytes object.
pub fn bytes_repr(b: &[u8]) -> String {
    let quote = if b.contains(&b'\'') && !b.contains(&b'"') { '"' } else { '\'' };
    let mut s = String::new();
    s.push('b');
    s.push(quote);
    for &c in b {
        match c {
            b'\\' => s.push_str("\\\\"),
            b'\t' => s.push_str("\\t"),
            b'\n' => s.push_str("\\n"),
            b'\r' => s.push_str("\\r"),
            c if c as char == quote => {
                s.push('\\');
                s.push(c as char);
            }
            0x20..=0x7E => s.push(c as char),
            c => s.push_str(&format!("\\x{c:02x}")),
        }
    }
    s.push(quote);
    s
}

/// Python's repr() of a list of ints.
pub fn list_repr<T: std::fmt::Display>(v: &[T]) -> String {
    format!("[{}]", v.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(", "))
}

/// Python's repr() of a list of plain strings.
pub fn str_list_repr(v: &[String]) -> String {
    format!("[{}]", v.iter().map(|x| format!("'{x}'")).collect::<Vec<_>>().join(", "))
}

pub fn read_file(path: &str) -> R<Vec<u8>> {
    std::fs::read(path).map_err(|e| format!("{path}: {e}"))
}
