//! Port of tools/regress.py: the full regression test. Boots builds in QEMU and checks shell output.
//!
//!     derptool regress [--jobs N] [--only g1,g2] [--list] [--skip-heavy] [build dir] [work dir] [linuxwin.img]
//!
//! The checks are split into groups; every group runs its boots one after the other in a work directory of its own
//! (own vars.fd, esp, disk copies, ports), up to N groups at the same time (default 4). The results are printed in
//! the fixed order of the group list, whatever finished first.
//!
//! "-" stands for the default of a position. The build dir defaults to build-rs of this checkout (built with
//! kernel\build.bat when it is missing), the work dir to .regress/<branch> (cleared at the start, so every branch or
//! git worktree has its own). The optional image is a disk made by real Linux tools (NTFS p1, ext4 p2).
//! QEMU_DIR can be overridden, PORT fixes the serial port. Everything runs headless; nothing is written outside the
//! project (TEMP/TMP of all children are .scratch/tmp). std only.
#![allow(dead_code)]

use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::ops::Index;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

// ---------------------------------------------------------------------------------------------------------------
// small helpers

fn fatal(msg: &str) -> ! {
    eprintln!("regress: {msg}");
    // in a group thread: unwind (the QEMU guards kill their children), the runner reports the group as aborted
    if std::thread::current().name().map(|n| n.starts_with("group-")).unwrap_or(false) {
        std::panic::resume_unwind(Box::new("regress fatal"));
    }
    std::process::exit(1);
}

fn clean(p: &Path) -> PathBuf {
    let p = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn project_root() -> PathBuf {
    clean(&Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(".."))
}

fn now_secs() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn timegm(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> f64 {
    (days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + s) as f64
}

fn rmtree(p: &Path) {
    let _ = fs::remove_dir_all(p);
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for e in fs::read_dir(from)? {
        let e = e?;
        let t = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &t)?;
        } else {
            fs::copy(e.path(), t)?;
        }
    }
    Ok(())
}

fn s_(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn base(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

static PORTS: Mutex<Vec<u16>> = Mutex::new(Vec::new());

/// A free port pair (p, p+1); handed out once per run, so concurrent boots never get the same one.
fn free_port() -> u16 {
    let mut used = PORTS.lock().unwrap_or_else(|e| e.into_inner());
    for _ in 0..500 {
        if let Ok(a) = TcpListener::bind("127.0.0.1:0") {
            if let Ok(addr) = a.local_addr() {
                let p = addr.port();
                if p < 65535 && !used.contains(&p) && !used.contains(&(p + 1)) && TcpListener::bind(("127.0.0.1", p + 1)).is_ok() {
                    used.push(p);
                    used.push(p + 1);
                    return p;
                }
            }
        }
    }
    drop(used);
    fatal("no free port");
}

fn last_chars(s: &str, n: usize) -> &str {
    let count = s.chars().count();
    if count <= n {
        return s;
    }
    let skip = count - n;
    let at = s.char_indices().nth(skip).map(|(i, _)| i).unwrap_or(0);
    &s[at..]
}

macro_rules! sv {
    ($($x:expr),* $(,)?) => { vec![$($x.to_string()),*] };
}

/// One step of a boot: a command line, raw bytes (sent as they are) or a pause.
#[derive(Clone)]
enum Step {
    C(String),
    B(Vec<u8>),
    /// a fixed pause (only where the test is about time passing)
    W(f64),
    /// waits until the text shows up in the output (at most that many seconds)
    U(&'static str, f64),
}

impl From<&str> for Step {
    fn from(s: &str) -> Step {
        Step::C(s.to_string())
    }
}
impl From<String> for Step {
    fn from(s: String) -> Step {
        Step::C(s)
    }
}
impl<const N: usize> From<&[u8; N]> for Step {
    fn from(b: &[u8; N]) -> Step {
        Step::B(b.to_vec())
    }
}

macro_rules! steps {
    ($($x:expr),* $(,)?) => { vec![$(Step::from($x)),*] };
}

/// The outputs of the commands of a boot; indexes past the end give "".
struct Outs(Vec<String>);

static EMPTY: String = String::new();

impl Index<usize> for Outs {
    type Output = String;
    fn index(&self, i: usize) -> &String {
        self.0.get(i).unwrap_or(&EMPTY)
    }
}

impl Outs {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn all(&self) -> std::slice::Iter<'_, String> {
        self.0.iter()
    }
}

fn has_all(t: &str, parts: &[&str]) -> bool {
    parts.iter().all(|p| t.contains(p))
}

// ---------------------------------------------------------------------------------------------------------------
// sha256

fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01,
        0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc,
        0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
        0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08,
        0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
        0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend(((data.len() as u64) * 8).to_be_bytes());
    for block in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 32];
    for (i, x) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&x.to_be_bytes());
    }
    out
}

fn sha_hex(data: &[u8]) -> String {
    sha256(data).iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------------------------------------------
// the QEMU connection of one boot

struct Conn {
    stream: TcpStream,
    log: Vec<u8>,
    closed: bool,
    /// end of the last prompt found in the log
    after: usize,
}

fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

impl Conn {
    fn fill(&mut self, buf: &mut [u8]) {
        match self.stream.read(buf) {
            Ok(0) => self.closed = true, // the peer closed: QEMU is gone
            Ok(n) => self.log.extend_from_slice(&buf[..n]),
            Err(_) => {}
        }
    }

    /// Reads until `mark` shows up in the new output (or the time is up, or the connection is closed).
    fn until(&mut self, mark: &[u8], seconds: f64) -> String {
        let start = self.log.len();
        self.wait_from(start, None, mark, seconds)
    }

    /// Like `until`, but the mark only counts after the first appearance of `echo` (the typed command line comes back
    /// first; a prompt still in flight from the command before cannot end the wait too early).
    fn wait_from(&mut self, start: usize, echo: Option<&[u8]>, mark: &[u8], seconds: f64) -> String {
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        let mut buf = vec![0u8; 65536];
        while Instant::now() < end && !self.closed {
            self.fill(&mut buf);
            if self.found(start, echo, mark) {
                break;
            }
        }
        String::from_utf8_lossy(&self.log[start..]).replace('\r', "")
    }

    fn found(&mut self, start: usize, echo: Option<&[u8]>, mark: &[u8]) -> bool {
        let t = &self.log[start..];
        let from = match echo {
            Some(e) => find_sub(t, e).map(|p| p + e.len()),
            None => Some(0),
        };
        if let Some(f) = from {
            if let Some(p) = find_sub(&t[f..], mark) {
                self.after = start + f + p + mark.len();
                return true;
            }
        }
        false
    }
}

/// A QEMU child that is killed when the guard goes away (also when a group thread unwinds).
struct Qemu(std::process::Child);

impl Drop for Qemu {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

// ---------------------------------------------------------------------------------------------------------------
// a minimal NTFS reader: only what is needed to read hello.txt and big.bin of the reference image

struct Ntfs {
    f: fs::File,
    start: u64,
    cluster: u64,
    record: u64,
    mft: Vec<(u64, Option<u64>)>, // (count, lcn)
    mft_size: u64,
}

struct Attr {
    kind: u32,
    name: Vec<u16>,
    data: Vec<u8>,
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

impl Ntfs {
    fn open(path: &Path, start_sector: u64) -> Option<Ntfs> {
        let f = fs::File::open(path).ok()?;
        let mut v = Ntfs { f, start: start_sector * 512, cluster: 0, record: 0, mft: Vec::new(), mft_size: 0 };
        let boot = v.read(0, 512)?;
        let sector = u16_at(&boot, 11) as u64;
        v.cluster = sector * boot[13] as u64;
        let mft_lcn = u64_at(&boot, 48);
        let size = boot[64] as i8 as i64;
        v.record = if size > 0 { size as u64 * v.cluster } else { 1u64 << (-size) };
        let first = v.read(mft_lcn * v.cluster, v.record as usize)?;
        let rec = Self::fix(&first)?;
        for a in Self::attrs(&rec) {
            if a.kind == 0x80 && a.name.is_empty() && a.data[8] != 0 {
                v.mft = Self::decode_runs(&a.data)?.into_iter().map(|(_, c, l)| (c, l)).collect();
                v.mft_size = u64_at(&a.data, 0x30);
            }
        }
        Some(v)
    }

    fn read(&mut self, offset: u64, length: usize) -> Option<Vec<u8>> {
        self.f.seek(SeekFrom::Start(self.start + offset)).ok()?;
        let mut b = vec![0u8; length];
        self.f.read_exact(&mut b).ok()?;
        Some(b)
    }

    fn fix(block: &[u8]) -> Option<Vec<u8>> {
        let mut b = block.to_vec();
        if b.len() < 48 || &b[..4] != b"FILE" {
            return None;
        }
        let off = u16_at(&b, 4) as usize;
        let count = u16_at(&b, 6) as usize;
        if count != b.len() / 512 + 1 || off + count * 2 > b.len() {
            return None;
        }
        for i in 1..count {
            let at = i * 512 - 2;
            let (a, c) = (b[off + 2 * i], b[off + 2 * i + 1]);
            b[at] = a;
            b[at + 1] = c;
        }
        Some(b)
    }

    fn attrs(rec: &[u8]) -> Vec<Attr> {
        let mut out = Vec::new();
        let mut at = u16_at(rec, 0x14) as usize;
        while at + 8 <= rec.len() {
            let kind = u32_at(rec, at);
            if kind == 0xFFFF_FFFF {
                break;
            }
            let length = u32_at(rec, at + 4) as usize;
            if length < 0x18 || at + length > rec.len() {
                break;
            }
            let nlen = rec[at + 9] as usize;
            let noff = u16_at(rec, at + 10) as usize;
            let name = (0..nlen).map(|i| u16_at(rec, at + noff + 2 * i)).collect();
            out.push(Attr { kind, name, data: rec[at..at + length].to_vec() });
            at += length;
        }
        out
    }

    fn decode_runs(a: &[u8]) -> Option<Vec<(u64, u64, Option<u64>)>> {
        let mut at = u16_at(a, 0x20) as usize;
        let (mut vcn, mut lcn) = (0u64, 0i64);
        let mut runs = Vec::new();
        while at < a.len() && a[at] != 0 {
            let ls = (a[at] & 15) as usize;
            let os = (a[at] >> 4) as usize;
            let mut count = 0u64;
            for i in 0..ls {
                count |= (*a.get(at + 1 + i)? as u64) << (8 * i);
            }
            let mut delta = 0i64;
            for i in 0..os {
                delta |= (*a.get(at + 1 + ls + i)? as i64) << (8 * i);
            }
            if os > 0 && os < 8 && a[at + ls + os] & 0x80 != 0 {
                delta |= -1i64 << (8 * os);
            }
            at += 1 + ls + os;
            if os > 0 {
                lcn += delta;
                runs.push((vcn, count, Some(lcn as u64)));
            } else {
                runs.push((vcn, count, None));
            }
            vcn += count;
        }
        Some(runs)
    }

    fn read_runs(&mut self, runs: &[(u64, u64, Option<u64>)], size: u64) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        for &(_, count, lcn) in runs {
            match lcn {
                Some(l) => out.extend(self.read(l * self.cluster, (count * self.cluster) as usize)?),
                None => out.extend(vec![0u8; (count * self.cluster) as usize]),
            }
        }
        out.truncate(size as usize);
        Some(out)
    }

    /// The unnamed $DATA of a record.
    fn data_of(&mut self, rec: &[u8]) -> Option<Vec<u8>> {
        for a in Self::attrs(rec) {
            if a.kind == 0x80 && a.name.is_empty() {
                if a.data[8] == 0 {
                    let off = u16_at(&a.data, 0x14) as usize;
                    let len = u32_at(&a.data, 0x10) as usize;
                    return a.data.get(off..off + len).map(|s| s.to_vec());
                }
                let size = u64_at(&a.data, 0x30);
                let runs = Self::decode_runs(&a.data)?;
                return self.read_runs(&runs, size);
            }
        }
        None
    }

    /// The content of a file in the root directory (MFT record 5), found by a scan of the MFT.
    fn root_file(&mut self, name: &str) -> Option<Vec<u8>> {
        let all = {
            let runs: Vec<(u64, u64, Option<u64>)> = self.mft.iter().map(|&(c, l)| (0, c, l)).collect();
            let size = self.mft_size;
            self.read_runs(&runs, size)?
        };
        let want: Vec<u16> = name.encode_utf16().collect();
        for rec_bytes in all.chunks(self.record as usize) {
            if rec_bytes.len() < self.record as usize {
                break;
            }
            let Some(rec) = Self::fix(rec_bytes) else { continue };
            if u16_at(&rec, 0x16) & 1 == 0 {
                continue;
            }
            for a in Self::attrs(&rec) {
                if a.kind != 0x30 || a.data[8] != 0 {
                    continue;
                }
                let off = u16_at(&a.data, 0x14) as usize;
                let v = &a.data[off..];
                if v.len() < 0x42 || u64_at(v, 0) & 0xFFFF_FFFF_FFFF != 5 || v[0x41] == 2 {
                    continue;
                }
                let nlen = v[0x40] as usize;
                if v.len() < 0x42 + nlen * 2 {
                    continue;
                }
                let n: Vec<u16> = (0..nlen).map(|i| u16_at(v, 0x42 + 2 * i)).collect();
                if n == want {
                    return self.data_of(&rec);
                }
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------------------------------------------
// exFAT test volume and its structure check

fn rot32(total: u32, b: u8) -> u32 {
    ((total >> 1) | ((total & 1) << 31)).wrapping_add(b as u32)
}

fn make_exfat_disk(path: &Path) {
    let (sectors, spc): (u32, u32) = (65536, 8);
    let (fat_off, fat_len, heap_off): (u32, u32, u32) = (128, 64, 256);
    let clusters = (sectors - heap_off) / spc;
    let mut bs = vec![0u8; 512];
    bs[0..3].copy_from_slice(&[0xeb, 0x76, 0x90]);
    bs[3..11].copy_from_slice(b"EXFAT   ");
    bs[64..72].copy_from_slice(&2048u64.to_le_bytes());
    bs[72..80].copy_from_slice(&(sectors as u64).to_le_bytes());
    for (i, v) in [fat_off, fat_len, heap_off, clusters, 4].iter().enumerate() {
        bs[80 + i * 4..84 + i * 4].copy_from_slice(&v.to_le_bytes());
    }
    bs[100..104].copy_from_slice(&0x12345678u32.to_le_bytes());
    bs[104..106].copy_from_slice(&0x0100u16.to_le_bytes());
    bs[106..108].copy_from_slice(&0u16.to_le_bytes());
    bs[108] = 9;
    bs[109] = (spc.ilog2()) as u8; // bit_length - 1
    bs[110] = 1;
    bs[111] = 0x80;
    bs[510] = 0x55;
    bs[511] = 0xaa;
    let mut region = bs;
    region.extend(vec![0u8; 512 * 10]);
    for i in 1..9 {
        region[i * 512 + 508..i * 512 + 512].copy_from_slice(&[0, 0, 0x55, 0xaa]);
    }
    let mut total = 0u32;
    for (i, &b) in region.iter().enumerate() {
        if i != 106 && i != 107 && i != 112 {
            total = rot32(total, b);
        }
    }
    for _ in 0..128 {
        region.extend(total.to_le_bytes());
    }
    let mut vol = vec![0u8; sectors as usize * 512];
    vol[..region.len()].copy_from_slice(&region);
    vol[12 * 512..12 * 512 + region.len()].copy_from_slice(&region);
    let mut fat = Vec::new();
    for v in [0xFFFFFFF8u32, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF] {
        fat.extend(v.to_le_bytes());
    }
    let fo = fat_off as usize * 512;
    vol[fo..fo + fat.len()].copy_from_slice(&fat);
    let heap = heap_off as usize * 512;
    let cb = spc as usize * 512;
    vol[heap] = 0x07;
    let upcase = [0xffu8; 4];
    vol[heap + cb..heap + cb + 4].copy_from_slice(&upcase);
    let mut usum = 0u32;
    for &b in &upcase {
        usum = rot32(usum, b);
    }
    let r = heap + 2 * cb;
    vol[r] = 0x81;
    vol[r + 20..r + 24].copy_from_slice(&2u32.to_le_bytes());
    vol[r + 24..r + 32].copy_from_slice(&(((clusters + 7) / 8) as u64).to_le_bytes());
    vol[r + 32] = 0x82;
    vol[r + 36..r + 40].copy_from_slice(&usum.to_le_bytes());
    vol[r + 52..r + 56].copy_from_slice(&3u32.to_le_bytes());
    vol[r + 56..r + 64].copy_from_slice(&(upcase.len() as u64).to_le_bytes());
    let mut mbr = vec![0u8; 512];
    mbr[446 + 4] = 0x07;
    mbr[446 + 8..446 + 12].copy_from_slice(&2048u32.to_le_bytes());
    mbr[446 + 12..446 + 16].copy_from_slice(&sectors.to_le_bytes());
    mbr[510] = 0x55;
    mbr[511] = 0xaa;
    let mut out = mbr;
    out.extend(vec![0u8; 2048 * 512 - 512]);
    out.extend(vol);
    if fs::write(path, out).is_err() {
        fatal("cannot write the exFAT image");
    }
}

/// None if the volume is clean, every file's clusters are in the bitmap exactly once and nothing else is.
fn exfat_disk_problem(path: &Path) -> Option<String> {
    let all = fs::read(path).ok()?;
    let d = &all[2048 * 512..];
    let cb = 512usize << d[109];
    let fat_off = u32_at(d, 80) as usize;
    let heap_off = u32_at(d, 88) as usize;
    let clusters = u32_at(d, 92) as usize;
    let root = u32_at(d, 96) as usize;
    if u16_at(d, 106) & 2 != 0 {
        return Some("volume still dirty".into());
    }
    let cluster = |c: usize| -> &[u8] {
        let o = (heap_off * 512 + c.wrapping_sub(2) * cb).min(d.len());
        &d[o..(o + cb).min(d.len())]
    };
    let mut used: BTreeSet<usize> = [2, 3, 4].into_iter().collect();
    let raw = cluster(root);
    let mut i = 0;
    while i < raw.len() / 32 && raw[i * 32] != 0 {
        if raw[i * 32] != 0x85 {
            i += 1;
            continue;
        }
        let n = raw[i * 32 + 1] as usize + 1;
        let set = &raw[i * 32..((i + n) * 32).min(raw.len())];
        if set.len() < 64 {
            return Some("entry set too short".into());
        }
        let mut s = 0u16;
        for (k, &b) in set.iter().enumerate() {
            if k != 2 && k != 3 {
                s = ((s >> 1) | ((s & 1) << 15)).wrapping_add(b as u16);
            }
        }
        if s != u16_at(set, 2) {
            return Some(format!("bad checksum of the entry set at {i}"));
        }
        let flags = set[33];
        let valid = u64_at(set, 40);
        let first = u32_at(set, 52) as usize;
        let length = u64_at(set, 56);
        let mut c = first;
        for _ in 0..length.div_ceil(cb as u64) {
            if used.contains(&c) {
                return Some(format!("cluster {c} used twice"));
            }
            used.insert(c);
            c = if flags & 2 != 0 {
                c + 1
            } else {
                match d.get(fat_off * 512 + c * 4..fat_off * 512 + c * 4 + 4) {
                    Some(b) => u32::from_le_bytes(b.try_into().unwrap()) as usize,
                    None => return Some("FAT entry out of range".into()),
                }
            };
        }
        if (length != 0 && flags & 2 == 0 && c != 0xFFFF_FFFF) || valid > length {
            return Some("damaged chain or valid length".into());
        }
        i += n;
    }
    let bitmap = cluster(2);
    let mut marked = BTreeSet::new();
    for c in 2..clusters + 2 {
        if bitmap.get((c - 2) / 8).map(|b| b >> ((c - 2) % 8) & 1 == 1).unwrap_or(false) {
            marked.insert(c);
        }
    }
    if marked != used {
        return Some("the bitmap differs from the files".into());
    }
    None
}

// ---------------------------------------------------------------------------------------------------------------
// scenario of the range I/O test on FAT32 / exFAT

struct Scenario {
    files: Vec<(String, Vec<u8>)>,
    steps: Vec<String>,
    expected: Vec<(String, String, usize)>,
}

impl Scenario {
    fn file(&mut self, f: &str) -> &mut Vec<u8> {
        &mut self.files.iter_mut().find(|(n, _)| n == f).unwrap().1
    }
    fn checked(&mut self, f: &str) {
        self.steps.push(format!("sha256 {f}"));
        self.steps.push(format!("stat {f}"));
        let b = self.file(f).clone();
        self.expected.push((f.to_string(), sha_hex(&b), b.len()));
    }
    fn write(&mut self, f: &str, t: &str) {
        let mut data = t.as_bytes().to_vec();
        data.push(b'\n');
        match self.files.iter_mut().find(|(n, _)| n == f) {
            Some(e) => e.1 = data,
            None => self.files.push((f.to_string(), data)),
        }
        self.steps.push(format!("write {f} {t}"));
        self.checked(f);
    }
    fn poke(&mut self, f: &str, off: usize, t: &str) {
        let b = self.file(f);
        if b.len() < off + t.len() {
            b.resize(off + t.len(), 0);
        }
        b[off..off + t.len()].copy_from_slice(t.as_bytes());
        self.steps.push(format!("poke {f} {off} {t}"));
        self.checked(f);
    }
    fn trunc(&mut self, f: &str, n: usize) {
        self.file(f).resize(n, 0);
        self.steps.push(format!("truncate {f} {n}"));
        self.checked(f);
    }
}

fn range_scenario(mount: &str, wide: bool) -> (Vec<String>, Vec<(String, String, usize)>) {
    let mut sc = Scenario { files: Vec::new(), steps: vec![format!("mount {mount} -w")], expected: Vec::new() };
    if wide {
        // 4 KiB clusters, two files side by side so that growing one has to give up its contiguity
        sc.write("a.bin", &"A".repeat(100));
        sc.write("b.bin", &"B".repeat(100));
        for k in 1..40 {
            sc.poke("a.bin", 100 * k + 1, &format!("a{k:02}").repeat(33));
        }
        sc.trunc("a.bin", 8192);
        sc.poke("a.bin", 4090, "0123456789ABCDEF");
        sc.poke("b.bin", 4090, "boundary-crossing");
        sc.poke("a.bin", 4096 * 3 + 5, "gap-write");
        sc.poke("b.bin", 16000, "far");
        sc.trunc("b.bin", 4096);
        sc.trunc("b.bin", 4097);
        sc.poke("a.bin", 8190, "xy");
        sc.trunc("a.bin", 0);
        sc.poke("a.bin", 4096, "after-empty");
        sc.trunc("b.bin", 100000);
        sc.poke("b.bin", 4096 * 10 - 3, "end-of-cluster");
    } else {
        sc.write("t.txt", "0123456789");
        sc.poke("t.txt", 3, "ABC");
        sc.trunc("t.txt", 4);
        sc.write("big.txt", &"x".repeat(100));
        for k in 1..13u8 {
            sc.poke("big.txt", 100 * k as usize + 1, &((65 + k) as char).to_string().repeat(100));
        }
        sc.poke("big.txt", 510, "XYZW");
        sc.poke("big.txt", 1020, "0123456789");
        sc.poke("big.txt", 5000, "END");
        for n in [700, 3000, 1024, 1025, 0] {
            sc.trunc("big.txt", n);
        }
        sc.poke("big.txt", 0, "again");
        sc.write("e.txt", "x");
        sc.trunc("e.txt", 0);
        sc.poke("e.txt", 1030, "Q");
        sc.write("f.txt", &"z".repeat(100));
        sc.trunc("f.txt", 512);
        sc.poke("f.txt", 512, "tail");
        sc.trunc("f.txt", 1024);
    }
    sc.steps.push("umount".into());
    sc.steps.push(format!("mount {mount}"));
    let names: Vec<String> = sc.files.iter().map(|(n, _)| n.clone()).collect();
    for f in &names {
        sc.steps.push(format!("sha256 {f}"));
        sc.steps.push(format!("stat {f}"));
        let b = sc.file(f).clone();
        sc.expected.push((f.clone(), sha_hex(&b), b.len()));
    }
    let first = names[0].clone();
    sc.steps.push(format!("peek {first} 2 5"));
    sc.steps.push(format!("peek {first} 100000 5"));
    (sc.steps, sc.expected)
}

/// All 64-digit hex numbers at the start of a line that are followed by two spaces and a slash.
fn find_shas(text: &str) -> Vec<String> {
    text.split('\n')
        .filter_map(|l| {
            let b = l.as_bytes();
            if b.len() >= 67 && b[..64].iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) && &b[64..67] == b"  /" {
                Some(l[..64].to_string())
            } else {
                None
            }
        })
        .collect()
}

/// All numbers N in "file, N bytes".
fn find_sizes(text: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for (i, _) in text.match_indices("file, ") {
        let rest = &text[i + 6..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() && rest[digits.len()..].starts_with(" bytes") {
            if let Ok(n) = digits.parse() {
                out.push(n);
            }
        }
    }
    out
}

/// The numbers N of every "vector 0x..: N interrupts".
fn vector_counts(text: &str) -> Vec<u64> {
    let mut out = Vec::new();
    for (i, _) in text.match_indices("vector 0x") {
        let rest = &text[i + 9..];
        let hex = rest.chars().take_while(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()).count();
        if hex == 0 || !rest[hex..].starts_with(": ") {
            continue;
        }
        let r2 = &rest[hex + 2..];
        let digits: String = r2.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() && r2[digits.len()..].starts_with(" interrupts") {
            if let Ok(n) = digits.parse() {
                out.push(n);
            }
        }
    }
    out
}

/// "YYYY-MM-DD HH:MM:SS UTC" -> seconds since the epoch.
fn find_utc(text: &str) -> Option<f64> {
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
fn hexbytes(text: &str) -> Vec<u8> {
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
fn measure(path: &Path) -> Option<(f64, f64, i32)> {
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

// ---------------------------------------------------------------------------------------------------------------
// a tiny web server (the Python test used http.server), reached from QEMU as 10.0.2.2

fn serve(www: PathBuf) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| fatal("cannot start the web server"));
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let www = www.clone();
            std::thread::spawn(move || handle(conn, &www));
        }
    });
    port
}

fn handle(mut s: TcpStream, www: &Path) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let mut req = Vec::new();
    let mut buf = [0u8; 4096];
    // the end of the header: an empty line, with CRLF or (as `twoconn` sends it) a bare LF
    while !req.windows(4).any(|w| w == b"\r\n\r\n") && !req.windows(2).any(|w| w == b"\n\n") && req.len() < 16384 {
        match s.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => req.extend_from_slice(&buf[..n]),
        }
    }
    let text = String::from_utf8_lossy(&req).into_owned();
    let line = text.lines().next().unwrap_or("");
    let target = line.split_whitespace().nth(1).unwrap_or("/");
    let target = target.split('?').next().unwrap_or("/");
    let rel = target.trim_start_matches('/');
    let reply = |status: &str, ctype: &str, extra: &str, body: &[u8]| {
        let head = format!("HTTP/1.0 {status}\r\nServer: derp-regress\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n", body.len());
        let mut out = head.into_bytes();
        out.extend_from_slice(body);
        out
    };
    let out = if rel.split('/').any(|c| c == "..") {
        reply("404 Not Found", "text/plain", "", b"not found\n")
    } else {
        let mut path = www.join(rel);
        let mut moved = None;
        if path.is_dir() {
            if !target.ends_with('/') {
                moved = Some(format!("{target}/"));
            } else {
                path = path.join("index.html");
            }
        }
        match moved {
            Some(loc) => reply("301 Moved Permanently", "text/html", &format!("Location: {loc}\r\n"), b""),
            None => match fs::read(&path) {
                Ok(body) => {
                    let ctype = if path.extension().map(|e| e == "html").unwrap_or(false) { "text/html" } else { "text/plain" };
                    reply("200 OK", ctype, "", &body)
                }
                Err(_) => reply("404 Not Found", "text/plain", "", b"not found\n"),
            },
        }
    };
    // headers and body in two sends, like http.server does
    let split = out.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4).unwrap_or(out.len());
    let _ = s.write_all(&out[..split]);
    let _ = s.flush();
    let _ = s.write_all(&out[split..]);
    let _ = s.flush();
}

// ---------------------------------------------------------------------------------------------------------------
// the test run: the context of one group

struct R {
    name: &'static str,
    root: PathBuf,
    build: PathBuf,
    /// the work directory of this group
    work: PathBuf,
    /// the shared work directory (user.img and friends made before the groups start)
    base_work: PathBuf,
    image: Option<PathBuf>,
    qemu_dir: PathBuf,
    tmp: PathBuf,
    web_port: u16,
    udisk: PathBuf,
    esp_ready: std::cell::Cell<bool>,
    lines: Vec<String>,
    names: Vec<String>,
    failures: Vec<String>,
}

fn command(prog: impl AsRef<std::ffi::OsStr>, tmp: &Path) -> Command {
    let mut c = Command::new(prog);
    c.env("TEMP", tmp).env("TMP", tmp).env("TMPDIR", tmp);
    c
}

fn netargs() -> Vec<String> {
    sv!["-netdev", "user,id=n0", "-device", "e1000,netdev=n0"]
}

fn cargo_build(root: &Path, tmp: &Path, dir: &str, env: &[(&str, String)]) {
    let mut c = command("cargo", tmp);
    c.args(["build", "--release"]).current_dir(root.join(dir));
    for (k, v) in env {
        c.env(k, v);
    }
    let out = c.output().unwrap_or_else(|e| fatal(&format!("cannot run cargo: {e}")));
    if !out.status.success() {
        fatal(&format!("cargo build in {dir} failed:\n{}", last_chars(&String::from_utf8_lossy(&out.stderr), 2000)));
    }
}

impl R {
    fn check(&mut self, name: &str, ok: bool) {
        self.lines.push(format!("{}{}", if ok { "PASS " } else { "FAIL " }, name));
        self.names.push(name.to_string());
        if !ok {
            self.failures.push(name.to_string());
        }
    }

    /// A line of diagnostics, printed with the results of the group.
    fn say(&mut self, text: String) {
        self.lines.push(text);
    }

    fn cmd(&self, prog: impl AsRef<std::ffi::OsStr>) -> Command {
        command(prog, &self.tmp)
    }

    /// Runs `derptool <name> args`. Returns (exit code, stdout, stderr).
    fn tool(&self, name: &str, args: &[String]) -> (i32, String, String) {
        let exe = std::env::current_exe().unwrap_or_else(|_| fatal("cannot find derptool itself"));
        let out = self.cmd(&exe).arg(name).args(args).output().unwrap_or_else(|e| fatal(&format!("cannot run {name}: {e}")));
        let code = out.status.code().unwrap_or(-1);
        if code == 2 {
            fatal(&format!("derptool {name} is not available (exit 2): {}", String::from_utf8_lossy(&out.stderr)));
        }
        (code, String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
    }

    fn tool_ok(&self, name: &str, args: &[String]) {
        let (code, _, err) = self.tool(name, args);
        if code != 0 {
            fatal(&format!("{name} failed ({code}): {err}"));
        }
    }

    fn new_disk(&self, name: &str) -> PathBuf {
        let path = self.work.join(name);
        let _ = fs::remove_file(&path);
        self.tool_ok("mkdisk", &[s_(&path)]);
        path
    }

    fn disk_ok(&self, path: &Path) -> bool {
        self.tool("mkdisk", &["--check".to_string(), s_(path)]).0 == 0
    }

    fn qemu_exe(&self) -> PathBuf {
        self.qemu_dir.join(if cfg!(windows) { "qemu-system-x86_64.exe" } else { "qemu-system-x86_64" })
    }

    /// Boots one QEMU with the extra arguments and runs the steps; returns the output per command. A QEMU that does
    /// not come up (died, no connection) is started again, up to three times.
    fn boot(&self, extra: Vec<String>, steps: Vec<Step>) -> Outs {
        for _ in 0..3 {
            if let Some(o) = self.boot_once(&extra, &steps) {
                return o;
            }
            eprintln!("[{}] QEMU did not come up, starting it again", self.name);
        }
        eprintln!("[{}] boot: cannot connect to QEMU", self.name);
        Outs(vec![String::new(); 64])
    }

    fn boot_once(&self, extra: &[String], steps: &[Step]) -> Option<Outs> {
        let share = self.qemu_dir.join("share");
        let _ = fs::copy(share.join("edk2-i386-vars.fd"), self.work.join("vars.fd"));
        if !self.esp_ready.get() {
            rmtree(&self.work.join("esp"));
            if let Err(e) = copy_dir(&self.build.join("esp"), &self.work.join("esp")) {
                fatal(&format!("cannot copy the esp: {e}"));
            }
            self.esp_ready.set(true);
        }
        let port = free_port();
        let mut args = sv![
            "-machine", "q35", "-m", "512", "-smp", "4", "-net", "none", "-display", "none", "-serial",
            format!("tcp:127.0.0.1:{port},server=on,wait=off"), "-drive",
            format!("if=pflash,format=raw,readonly=on,file={}", share.join("edk2-x86_64-code.fd").display()),
            "-drive", "if=pflash,format=raw,file=vars.fd", "-drive", "format=raw,file=fat:esp,if=none,id=boot,readonly=on",
            "-device", "virtio-blk-pci,drive=boot,bootindex=1"
        ];
        args.extend(extra.iter().cloned());
        let mut q = Qemu(
            self.cmd(self.qemu_exe())
                .args(&args)
                .current_dir(&self.work)
                .stderr(Stdio::null())
                .spawn()
                .unwrap_or_else(|e| fatal(&format!("cannot start QEMU: {e}"))),
        );
        let mut conn = None;
        let give_up = Instant::now() + Duration::from_secs(40);
        while Instant::now() < give_up {
            if let Ok(Some(_)) = q.0.try_wait() {
                return None;
            }
            if let Ok(s) = TcpStream::connect(("127.0.0.1", port)) {
                let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
                conn = Some(Conn { stream: s, log: Vec::new(), closed: false, after: 0 });
                break;
            }
            sleep(Duration::from_millis(50));
        }
        let mut c = conn?;
        c.until(b"derp> ", 90.0);
        if c.closed {
            return None;
        }
        c.after = c.log.len();
        let mut outputs = Vec::new();
        let mut carry = String::new();
        for step in steps {
            let (bytes, echo) = match step {
                Step::W(secs) => {
                    sleep(Duration::from_secs_f64(*secs));
                    continue;
                }
                Step::U(mark, secs) => {
                    // output that arrived since the last prompt counts too (it may have come while that was read)
                    let from = c.after;
                    carry = c.wait_from(from, None, mark.as_bytes(), *secs);
                    continue;
                }
                Step::C(s) => {
                    // a plain ASCII line is echoed back as typed: the prompt only counts after that
                    let plain = s.bytes().all(|b| (0x20..0x7f).contains(&b));
                    (s.clone().into_bytes(), if plain && !s.is_empty() { Some(s.clone().into_bytes()) } else { None })
                }
                Step::B(b) => (b.clone(), None),
            };
            let mut line = bytes;
            line.push(b'\r');
            let start = c.log.len();
            let _ = c.stream.write_all(&line);
            let out = c.wait_from(start, echo.as_deref(), b"derp> ", 60.0);
            outputs.push(carry + &out);
            carry = String::new();
        }
        drop(q);
        outputs.extend(std::iter::repeat_n(String::new(), 64));
        Some(Outs(outputs))
    }

    /// Runs the desktop driver (`derptool drive`) in a fresh work dir; returns (success, its stdout).
    fn gui(&self, sub: &str, disk: Option<&Path>, steps: &[&str]) -> (bool, String) {
        let w = self.work.join(sub);
        rmtree(&w);
        let _ = fs::create_dir_all(&w);
        let exe = std::env::current_exe().unwrap_or_else(|_| fatal("cannot find derptool itself"));
        let outfile = self.work.join(format!("{sub}.out.txt"));
        let f = fs::File::create(&outfile).unwrap_or_else(|e| fatal(&format!("cannot create {}: {e}", outfile.display())));
        let mut c = self.cmd(exe);
        c.arg("drive").arg("--work").arg(&w);
        if let Some(d) = disk {
            c.arg("--disk").arg(d);
        }
        c.arg("--efi").arg(self.build.join("esp").join("EFI").join("BOOT").join("BOOTX64.EFI"));
        c.arg("--port").arg(free_port().to_string());
        c.args(steps);
        c.stdout(f).stderr(Stdio::null());
        let mut child = c.spawn().unwrap_or_else(|e| fatal(&format!("cannot start the desktop driver: {e}")));
        let end = Instant::now() + Duration::from_secs(240);
        let ok = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st.success(),
                Ok(None) if Instant::now() < end => sleep(Duration::from_millis(100)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
            }
        };
        (ok, fs::read(&outfile).map(|b| String::from_utf8_lossy(&b).replace('\r', "")).unwrap_or_default())
    }

    fn ide(&self, file: &str, snapshot: bool) -> Vec<String> {
        sv![
            "-drive",
            format!("format=raw,file={file},if=none,id=u{}", if snapshot { ",snapshot=on" } else { "" }),
            "-device",
            "ide-hd,drive=u,bus=ide.1"
        ]
    }

    /// The group's own copy of the demo stick.
    fn u(&self) -> Vec<String> {
        self.ide("user.img", false)
    }

    /// Like `ide`, with the drive id d1 (used by the tests of the Linux made image).
    fn ide_d1(&self, file: &str, snapshot: bool) -> Vec<String> {
        sv![
            "-drive",
            format!("format=raw,file={file},if=none,id=d1{}", if snapshot { ",snapshot=on" } else { "" }),
            "-device",
            "ide-hd,drive=d1,bus=ide.1"
        ]
    }

    fn attach(&self, kind: &str, d: &str) -> Vec<String> {
        match kind {
            "ahci" => sv!["-drive", format!("format=raw,file={d},if=none,id=d1"), "-device", "ide-hd,drive=d1,bus=ide.1"],
            "nvme" => sv!["-drive", format!("format=raw,file={d},if=none,id=d1"), "-device", "nvme,drive=d1,serial=derp1"],
            _ => sv!["-device", "qemu-xhci,id=x", "-drive", format!("format=raw,file={d},if=none,id=d1"), "-device", "usb-storage,bus=x.0,drive=d1"],
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// the groups

const PROGS: u8 = 1; // needs the demo stick (user.img) of the shared work dir
const COPY: u8 = 2; // gets its own copy of it in the group's work dir
const IMAGE: u8 = 4; // needs the Linux made image
const WEB: u8 = 8; // needs the web server

struct Group {
    name: &'static str,
    needs: u8,
    /// takes long: left out by --skip-heavy
    heavy: bool,
    /// rough run time in seconds, for the order of the queue only
    weight: u32,
    checks: &'static [&'static str],
    run: fn(&mut R),
}

const GROUPS: &[Group] = &[
    Group {
        name: "shell",
        needs: 0,
        heavy: false,
        weight: 20,
        checks: &[
            "help", "memtest", "int3", "timer rate (N ticks in ~5 s)", "Up recalls the last command", "Up twice recalls an older one",
            "Down returns to an empty line", "date shows the clock", "UTF-8 echo", "invalid UTF-8 shows U+FFFD",
            "overlong, surrogate and too large are rejected", "backspace over a wide character", "backspace over a combining mark",
            "long line of wide characters", "console alive after Unicode", "shell: single quotes keep $X and | as text",
        ],
        run: g_shell,
    },
    Group {
        name: "shell-pipes",
        needs: PROGS | COPY,
        heavy: false,
        weight: 8,
        checks: &[
            "redirect: > and >> write files", "pipe: cat | wc", "pipe: ls | grep", "pipe: ls | sort -r | head -2", "quotes protect | and >",
            "pipe into a non-filter is refused", "source: runs a script with variables", "variables: $NAME, set and unset",
            "source: nesting is limited, missing file reported", "find and du", "stat, hexdump and cmp", "tee, rev and grep with a file",
        ],
        run: g_shell_pipes,
    },
    Group {
        name: "smp",
        needs: 0,
        heavy: false,
        weight: 5,
        checks: &["four CPUs started", "threads on all CPUs"],
        run: g_smp,
    },
    Group {
        name: "heavy-smp16",
        needs: 0,
        heavy: true,
        weight: 60,
        checks: &["16 CPUs and 16 GiB are used"],
        run: g_smp16,
    },
    Group {
        name: "fs-fat",
        needs: 0,
        heavy: false,
        weight: 14,
        checks: &[
            "ahci: FAT32 write and re-read", "ahci: FAT32 structure", "ahci: completion interrupts arrive", "nvme: FAT32 write and re-read",
            "nvme: FAT32 structure", "nvme: completion interrupts arrive", "usb: FAT32 write and re-read", "usb: FAT32 structure",
            "4K sectors: partitions found", "4K sectors: FAT32 write and re-read",
        ],
        run: g_fs_fat,
    },
    Group {
        name: "fs-fat-files",
        needs: 0,
        heavy: false,
        weight: 10,
        checks: &[
            "cp -r copies a folder tree", "mv moves a file into a folder", "touch, wc and head", "rm -r removes folders", "rm -r / is refused",
            "positional I/O (peek, poke, truncate)", "long names survive a remount", "long name with Unicode in a folder",
            "quoted name with a space", "FAT timestamp from the clock (N s off)", "long name removed, bad name refused",
        ],
        run: g_fs_fat_files,
    },
    Group {
        name: "fs-fat-range",
        needs: 0,
        heavy: false,
        weight: 15,
        checks: &[
            "FAT32: range I/O (peek, poke, truncate) matches the model", "FAT32: structure after range I/O",
            "FAT32 (wide): range I/O (peek, poke, truncate) matches the model", "FAT32 (wide): structure after range I/O",
        ],
        run: g_fs_fat_range,
    },
    Group {
        name: "fs-exfat",
        needs: 0,
        heavy: false,
        weight: 8,
        checks: &["exFAT: range I/O (peek, poke, truncate) matches the model", "exFAT: structure after range I/O"],
        run: g_fs_exfat,
    },
    Group {
        name: "fs-derpfs",
        needs: 0,
        heavy: false,
        weight: 4,
        checks: &["DerpFS: write and re-read", "DerpFS: non-ASCII names round-trip", "DerpFS: structure"],
        run: g_fs_derpfs,
    },
    Group {
        name: "fs-detect",
        needs: PROGS,
        heavy: false,
        weight: 5,
        checks: &["lsblk names BitLocker and APFS", "mount explains an unsupported volume"],
        run: g_fs_detect,
    },
    Group {
        name: "fs-ext4",
        needs: IMAGE,
        heavy: false,
        weight: 30,
        checks: &[
            "ext4: mount", "ext4: sums", "ext4: 300 files listed", "ext4: non-ASCII name listed", "ext4: non-ASCII name round-trip",
            "ext4: poke across a block boundary", "ext4: poke past the end leaves a gap of zeros", "ext4: truncate cuts, truncate grows with zeros",
            "ext4: poke inside a big file keeps its size", "ext4: file with several extents", "ext4: truncating a file with several extents",
            "ext4: several-extent changes survive a remount", "ext4: positional changes survive a remount",
        ],
        run: g_fs_ext4,
    },
    Group {
        name: "fs-ntfs",
        needs: IMAGE,
        heavy: false,
        weight: 25,
        checks: &[
            "NTFS: mount", "NTFS: sums", "NTFS: 300 files listed", "NTFS: non-ASCII name listed", "NTFS positional writes ran",
            "NTFS positional writes: structure, sizes and content checked from outside",
            "NTFS read_at: ranges over clusters, fragments, gaps and the end", "NTFS stat sizes",
        ],
        run: g_fs_ntfs,
    },
    Group {
        name: "sound",
        needs: PROGS | COPY,
        heavy: false,
        weight: 6,
        checks: &[
            "sound card found", "beep: 1000 Hz for 0.3 s (N Hz, N s)", "bad beep arguments are reported",
            "play: WAV file (22.05 kHz mono) at 800 Hz for 0.4 s (N Hz, N s)", "missing sound file is reported",
        ],
        run: g_sound,
    },
    Group {
        name: "process",
        needs: PROGS | COPY,
        heavy: false,
        weight: 16,
        checks: &[
            "AVX registers survive task switches", "without AVX the program notices", "program linked at a fixed address runs",
            "fixed address program: fork, threads, signals", "memmap shows the reserved range", "program seeks",
            "big file (3 MiB) written in pieces, patched, read back by range", "C library style system calls", "std program lists a directory",
            "std program asks for file sizes", "std threads: spawn, join, mutex and channel", "fork, wait and execve",
            "pipe, dup2, fork and exec", "signals: handler, default action, handler in a child", "syscall benchmark runs",
            "Rust std program with musl", "program copies a file", "program reads a file", "program sees a missing file",
            "program copies in several pieces", "program cannot write a read-only volume", "user program", "user cannot read kernel memory",
            "user cannot use cli", "system calls refuse bad input", "user memory", "sleep and exit code", "system survives",
        ],
        run: g_process,
    },
    Group {
        name: "process-bg",
        needs: PROGS | COPY,
        heavy: false,
        weight: 12,
        checks: &[
            "background: nothing running at first", "background: started, listed, killed", "background: its files are served at the prompt",
            "kill: unknown number refused, shell alive",
        ],
        run: g_process_bg,
    },
    Group {
        name: "win",
        needs: PROGS | COPY,
        heavy: false,
        weight: 6,
        checks: &["Windows program with Rust std and the MSVC runtime", "Windows program: PE loaded, kernel32 calls, files"],
        run: g_win,
    },
    Group {
        name: "net",
        needs: WEB,
        heavy: false,
        weight: 14,
        checks: &[
            "network card found", "address by DHCP", "ping gets answers", "web page over TCP", "large answer over TCP", "two TCP connections at once",
        ],
        run: g_net,
    },
    Group {
        name: "net-fetch",
        needs: PROGS | COPY | WEB,
        heavy: false,
        weight: 6,
        checks: &["fetch: downloads a file", "fetch: follows a redirect", "fetch: errors are reported"],
        run: g_net_fetch,
    },
    Group {
        name: "net-virtio",
        needs: WEB,
        heavy: false,
        weight: 14,
        checks: &["virtio-net: found, address by DHCP", "virtio-net: ping and a 60 KB page over TCP"],
        run: g_net_virtio,
    },
    Group {
        name: "tls",
        needs: 0,
        heavy: false,
        weight: 8,
        checks: &["https: unknown CA is refused", "https: TLS 1.3 page with a trusted CA", "https: wrong host name is refused"],
        run: g_tls,
    },
    Group {
        name: "crypto",
        needs: 0,
        heavy: false,
        weight: 4,
        checks: &["checksum, compression and TLS crypto selftest"],
        run: g_crypto,
    },
    Group {
        name: "gui-bgterm",
        needs: PROGS,
        heavy: false,
        weight: 45,
        checks: &["background program from the desktop terminal"],
        run: g_gui_bgterm,
    },
    Group {
        name: "gui-second",
        needs: 0,
        heavy: false,
        weight: 60,
        checks: &["desktop: a second terminal window"],
        run: g_gui_second,
    },
    Group {
        name: "gui-launch",
        needs: PROGS,
        heavy: false,
        weight: 20,
        checks: &["desktop: opening a program in the file browser runs it"],
        run: g_gui_launch,
    },
    Group {
        name: "gui-win",
        needs: PROGS,
        heavy: false,
        weight: 30,
        checks: &["desktop: a Windows program opens a window, gets clicks and keys"],
        run: g_gui_win,
    },
    Group {
        name: "gui-bgout",
        needs: PROGS,
        heavy: false,
        weight: 35,
        checks: &["desktop: background output with a second terminal open"],
        run: g_gui_bgout,
    },
    Group {
        name: "gui-block",
        needs: PROGS,
        heavy: false,
        weight: 40,
        checks: &["desktop: a program in one terminal does not block another"],
        run: g_gui_block,
    },
    Group {
        name: "gui-resize",
        needs: 0,
        heavy: false,
        weight: 20,
        checks: &["desktop: terminal window can be resized"],
        run: g_gui_resize,
    },
    Group {
        name: "gui-dnd",
        needs: 0,
        heavy: false,
        weight: 45,
        checks: &["desktop file browser: drag and drop moves a file"],
        run: g_gui_dnd,
    },
    Group {
        name: "gui-editor",
        needs: 0,
        heavy: false,
        weight: 50,
        checks: &["desktop editor edits and saves a file"],
        run: g_gui_editor,
    },
    Group {
        name: "gui-rename",
        needs: 0,
        heavy: false,
        weight: 50,
        checks: &["desktop file browser renames a file"],
        run: g_gui_rename,
    },
];

fn g_shell(r: &mut R) {
    // the console, timer, memory
    let o = r.boot(vec![], steps!["help", "mem", "memtest", "int3", "uptime", Step::W(5.0), "uptime"]);
    r.check("help", o[0].contains("shutdown"));
    r.check("memtest", o[2].contains("memtest: OK"));
    r.check("int3", o[3].contains("returned from breakpoint"));
    let ticks = |t: &str| -> Option<i64> { t.split('(').nth(1)?.split_whitespace().next()?.parse().ok() };
    match (ticks(&o[4]), ticks(&o[5])) {
        (Some(a), Some(b)) => r.check(&format!("timer rate ({} ticks in ~5 s)", b - a), (350..=800).contains(&(b - a))),
        _ => r.check("timer rate", false),
    }

    // command history with the arrow keys (ESC [ A is Up, ESC [ B is Down)
    let o = r.boot(vec![], steps!["echo first", "echo second", b"\x1b[A", b"\x1b[A\x1b[A", b"\x1b[A\x1b[A\x1b[B\x1b[B"]);
    r.check("Up recalls the last command", o[2].matches("second").count() == 2);
    r.check("Up twice recalls an older one", o[3].matches("first").count() == 2);
    r.check("Down returns to an empty line", !o[4].contains("\nfirst\n") && !o[4].contains("\nsecond\n"));

    let o = r.boot(vec![], steps!["date"]);
    r.check("date shows the clock", find_utc(&o[0]).map(|t| (t - now_secs()).abs() < 600.0).unwrap_or(false));

    // UTF-8 on the serial line: echo of the typed line and the output of echo
    let text = "€ éà ΔЖ 中文 é \u{1F600}";
    let o = r.boot(
        vec![],
        steps![
            format!("echo {text}"),
            b"echo a\xffb\xe2\x82", // invalid byte, truncated sequence before Enter
            b"echo \xc0\xaf/\xed\xa0\x80/\xf4\x90\x80\x80", // overlong, surrogate, too large
            "echo x中\x7f\x7fy",
            "echo xé\x7fy",
            format!("echo {}.", "中".repeat(90)),
            "echo ok"
        ],
    );
    r.check("UTF-8 echo", o[0].matches(text).count() == 2);
    r.check("invalid UTF-8 shows U+FFFD", o[1].contains("\na\u{FFFD}b\u{FFFD}\n"));
    r.check(
        "overlong, surrogate and too large are rejected",
        o[2].contains(&format!("\n{}/{}/{}\n", "\u{FFFD}".repeat(2), "\u{FFFD}".repeat(3), "\u{FFFD}".repeat(4))),
    );
    // DEL removes the wide character (two columns), the next one the space or x before it
    r.check("backspace over a wide character", o[3].contains(&format!("x中{}y\ny\n", "\x08 \x08".repeat(3))));
    r.check("backspace over a combining mark", o[4].contains("xé\x08 \x08y\nxy\n"));
    r.check("long line of wide characters", o[5].contains(&format!("\n{}.\n", "中".repeat(90))));
    r.check("console alive after Unicode", o[6].contains("\nok\n"));

    let qo = r.boot(vec![], steps!["set X=5", "echo '$X' \"a  b\" 'c d'", "echo 'x|y' | wc", "echo $X"]);
    r.check(
        "shell: single quotes keep $X and | as text",
        qo[1].contains("$X a  b c d") && qo[2].contains("1 lines, 1 words, 4 bytes") && qo[3].split('\n').nth(1) == Some("5"),
    );
}

fn g_shell_pipes(r: &mut R) {
    let op = r.boot(
        r.u(),
        steps![
            "mount d0p1 -w", "echo hello > r.txt", "cat r.txt", "echo more >> r.txt", "cat r.txt | wc", "ls | grep -i demo",
            "ls | sort -r | head -2", "echo \"a|b > c\"", "echo x | nosuch", "echo one two | tee t.txt", "cat t.txt",
            "echo apple banana | rev", "grep hello r.txt", "echo a > ", "source S.SH", "echo $WHO", "set", "unset WHO", "echo [$WHO]",
            "source R.SH", "source nothing.sh", "find tone", "find / -", "du", "stat hello.txt", "hexdump hello.txt 16",
            "cmp hello.txt hello.txt", "cmp hello.txt demo.elf"
        ],
    );
    r.check("redirect: > and >> write files", op[2].contains("hello") && op[2].contains("hello"));
    r.check("pipe: cat | wc", op[4].contains("2 lines, 2 words"));
    r.check("pipe: ls | grep", op[5].contains("DEMO.ELF") && !op[5].contains("MUSL.ELF"));
    r.check("pipe: ls | sort -r | head -2", op[6].matches('\n').count() == 3);
    r.check("quotes protect | and >", op[7].contains("a|b > c"));
    r.check("pipe into a non-filter is refused", op[8].contains("cannot read from a pipe"));
    r.check(
        "source: runs a script with variables",
        op[14].contains("hello world") && op[14].contains("ediwdlrow") && !op[14].contains("a test script"),
    );
    r.check("variables: $NAME, set and unset", op[15].contains("world") && op[16].contains("WHO=world") && op[18].contains("[]"));
    r.check("source: nesting is limited, missing file reported", op[19].contains("nested too deeply") && op[20].contains("source:"));
    r.check(
        "find and du",
        op[21].contains("/TONE.WAV") && op[21].contains("1 found") && op[23].contains("bytes in") && op[23].contains("files"),
    );
    r.check(
        "stat, hexdump and cmp",
        op[24].contains("file, 18 bytes") && op[25].contains("00000000  ") && op[26].contains("identical, 18 bytes") && op[27].contains("differ at byte"),
    );
    r.check(
        "tee, rev and grep with a file",
        op[10].contains("one two") && op[11].contains("ananab elppa") && op[12].contains("hello") && op[13].contains("file name is missing"),
    );
}

fn g_smp(r: &mut R) {
    let o = r.boot(vec![], steps!["cpus", "threadtest"]);
    r.check("four CPUs started", o[0].contains("CPU 3: APIC id 3"));
    r.check("threads on all CPUs", o[1].contains("threadtest: OK") && o[1].contains("4 CPU(s) used"));
}

fn g_smp16(r: &mut R) {
    let om = r.boot(sv!["-smp", "16", "-m", "16384"], steps!["mem", "cpus", "memtest", "threadtest"]);
    r.check(
        "16 CPUs and 16 GiB are used",
        om[0].contains("free of 16") && om[1].contains("CPU 15: APIC id 15") && om[2].contains("memtest: OK") && om[3].contains("16 CPU(s) used"),
    );
}

fn g_fs_fat(r: &mut R) {
    // FAT32 on AHCI, NVMe and USB
    for kind in ["ahci", "nvme", "usb"] {
        let disk = r.new_disk(&format!("{kind}.img"));
        let o = r.boot(
            r.attach(kind, &base(&disk)),
            steps![
                "mount d0p1 -w", "write new.txt written by DerpOS", "mkdir docs", "cp hello.txt docs/copy.txt",
                "write hello.txt overwritten", "write tmp.txt x", "rm tmp.txt", "mount d0p1", "cat new.txt",
                "cat docs/copy.txt", "cat hello.txt", "ls", "irq"
            ],
        );
        r.check(
            &format!("{kind}: FAT32 write and re-read"),
            o[8].contains("written by DerpOS") && o[9].contains("Hello from FAT32!") && o[10].contains("overwritten") && !o[11].to_lowercase().contains("tmp.txt"),
        );
        let ok = r.disk_ok(&disk);
        r.check(&format!("{kind}: FAT32 structure"), ok);
        if kind == "nvme" || kind == "ahci" {
            // q35 has an AHCI controller of its own that takes a vector too: the busiest vector counts
            let count = vector_counts(&o[12]).into_iter().max().unwrap_or(0);
            r.check(&format!("{kind}: completion interrupts arrive"), count > 10);
        }
    }

    // a disk with 4096-byte sectors (NVMe): partitions, reading and writing through the 512-byte view
    let d512 = r.new_disk("d512.img");
    let d4k = r.work.join("d4k.img");
    r.tool_ok("mk4k", &[s_(&d512), s_(&d4k)]);
    let o = r.boot(
        sv![
            "-drive", "format=raw,file=d4k.img,if=none,id=d1", "-device",
            "nvme,drive=d1,serial=derp4k,logical_block_size=4096,physical_block_size=4096"
        ],
        steps!["lsblk", "mount d0p1 -w", "write new.txt written on 4K", "cp hello.txt copy.txt", "mount d0p1", "cat new.txt", "cat copy.txt"],
    );
    r.check("4K sectors: partitions found", o[0].contains("d0p1") && o[0].contains("d0p2"));
    r.check("4K sectors: FAT32 write and re-read", o[5].contains("written on 4K") && o[6].contains("Hello from FAT32!"));
}

fn g_fs_fat_files(r: &mut R) {
    r.new_disk("early.img");

    // file commands on a FAT32 volume: recursive copy, move into a folder, recursive remove
    let o = r.boot(
        r.ide("early.img", false),
        steps![
            "mount d0p1 -w", "mkdir a", "write a/x.txt one", "mkdir a/b", "write a/b/y.txt two", "cp -r a c", "cat c/b/y.txt",
            "mv hello.txt c", "ls c", "touch t.txt", "wc a/x.txt", "head -1 a/b/y.txt", "rm -r a", "rm -r c", "ls", "rm -r /"
        ],
    );
    r.check("cp -r copies a folder tree", o[6].contains("two"));
    r.check("mv moves a file into a folder", o[8].contains("hello.txt") && !o[14].to_lowercase().contains("hello.txt"));
    r.check("touch, wc and head", o[14].contains("t.txt") && o[10].contains("1 lines, 1 words, 4 bytes") && o[11].contains("two"));
    r.check("rm -r removes folders", !o[14].contains("<DIR>"));
    r.check("rm -r / is refused", o[15].contains("refusing"));

    // positional access: read a range, write inside a file, grow it with a gap, cut it
    let o = r.boot(
        r.ide("early.img", false),
        steps![
            "mount d0p1 -w", "write range.txt 0123456789", "peek range.txt 2 5", "poke range.txt 3 ABC", "cat range.txt",
            "poke range.txt 14 Z", "stat range.txt", "truncate range.txt 4", "cat range.txt", "stat range.txt"
        ],
    );
    r.check(
        "positional I/O (peek, poke, truncate)",
        o[2].contains("23456") && o[4].contains("012ABC6789") && o[6].contains("file, 15 bytes") && o[8].contains("012A") && o[9].contains("file, 4 bytes"),
    );

    // long names on FAT32: created, listed, read back after a remount, removed
    let o = r.boot(
        r.ide("early.img", false),
        steps![
            "mount d0p1 -w", "write MixedCase.txt one", "mkdir Dokumente_und_Bilder", "write Dokumente_und_Bilder/Datei_äöü_€.txt two",
            "write a_really_long_file_name_number_two.document three", "write a_really_long_file_name_number_three.document four",
            "umount", "mount d0p1", "ls", "cat Dokumente_und_Bilder/Datei_äöü_€.txt", "mount d0p1 -w",
            "rm a_really_long_file_name_number_two.document", "write bad:name.txt x", "ls", "write \"My Notes.txt\" hello there", "cat \"My Notes.txt\""
        ],
    );
    r.check(
        "long names survive a remount",
        has_all(&o[8], &["MixedCase.txt", "Dokumente_und_Bilder", "a_really_long_file_name_number_two.document", "a_really_long_file_name_number_three.document"]),
    );
    r.check("long name with Unicode in a folder", o[9].contains("two"));
    r.check("quoted name with a space", o[15].contains("\nhello there\n"));
    // the entry of a file made by DerpOS carries the time of the clock (QEMU's clock is the host's, UTC)
    let fat_image = fs::read(r.work.join("early.img")).unwrap_or_default();
    let needle = b"MYNOTE~1TXT";
    let at = (1usize << 20..fat_image.len().saturating_sub(needle.len())).find(|&i| fat_image[i] == b'M' && &fat_image[i..i + needle.len()] == needle);
    match at {
        None => r.check("FAT timestamp from the clock", false),
        Some(at) => {
            let f = &fat_image;
            let mtime = u16_at(f, at + 22) as i64;
            let mdate = u16_at(f, at + 24) as i64;
            let made = timegm(1980 + (mdate >> 9), mdate >> 5 & 15, mdate & 31, mtime >> 11, mtime >> 5 & 63, (mtime & 31) * 2);
            let off = (now_secs() - made).abs();
            r.check(&format!("FAT timestamp from the clock ({off:.0} s off)"), off < 600.0);
        }
    }
    r.check("long name removed, bad name refused", !o[13].contains("number_two") && o[13].contains("number_three") && o[12].contains("not allowed"));
}

/// Native range I/O on FAT32 and exFAT: peek, poke and truncate against a model, across cluster borders, with gaps,
/// after a remount; then a structure check of the image.
fn range_check(r: &mut R, fs_name: &str, disk: PathBuf, wide: bool) {
    let (st, expected) = range_scenario("d0p1", wide || fs_name == "exFAT"); // exFAT clusters are 4 KiB too
    let o = r.boot(r.attach("ahci", &base(&disk)), st.iter().map(|s| Step::C(s.clone())).collect());
    let texts: Vec<&String> = o.0.iter().take(st.len()).collect();
    let shas: Vec<String> = texts.iter().flat_map(|t| find_shas(t)).collect();
    let sizes: Vec<usize> = texts.iter().flat_map(|t| find_sizes(t)).collect();
    let ok = shas == expected.iter().map(|e| e.1.clone()).collect::<Vec<_>>() && sizes == expected.iter().map(|e| e.2).collect::<Vec<_>>();
    r.check(&format!("{fs_name}: range I/O (peek, poke, truncate) matches the model"), ok && o[st.len() - 1].contains("0 bytes"));
    let structure = if fs_name == "exFAT" { exfat_disk_problem(&disk).is_none() } else { r.disk_ok(&disk) };
    r.check(&format!("{fs_name}: structure after range I/O"), structure);
}

fn g_fs_fat_range(r: &mut R) {
    let d = r.new_disk("range.img");
    range_check(r, "FAT32", d, false);
    let d = r.new_disk("range2.img");
    range_check(r, "FAT32 (wide)", d, true);
}

fn g_fs_exfat(r: &mut R) {
    let exfat_disk = r.work.join("exfat.img");
    make_exfat_disk(&exfat_disk);
    range_check(r, "exFAT", exfat_disk, false);
}

fn g_fs_derpfs(r: &mut R) {
    let disk = r.new_disk("derpfs.img");
    let o = r.boot(
        r.attach("ahci", &base(&disk)),
        steps![
            "mkfs d0p2 --force", "mount d0p2 -w", "mkdir d", "write d/a.txt kept", "cp d/a.txt b.txt", "rm d/a.txt", "mount d0p2", "cat b.txt", "ls d",
            "mount d0p2 -w", "mkdir \"Ordner €\"", "write \"Ordner €/中文 é.txt\" Inhalt ßЖ", "mount d0p2", "ls \"Ordner €\"", "cat \"Ordner €/中文 é.txt\"", "ls"
        ],
    );
    r.check("DerpFS: write and re-read", o[7].contains("kept") && !o[8].contains("a.txt"));
    r.check(
        "DerpFS: non-ASCII names round-trip",
        o[13].contains("  中文 é.txt\n") && o[14].contains("Inhalt ßЖ\n") && o[15].contains("Ordner €"),
    );
    let ok = r.tool("mkderpfs", &["check".to_string(), s_(&disk), "2".to_string()]).0 == 0;
    r.check("DerpFS: structure", ok);
}

fn g_fs_detect(r: &mut R) {
    // signatures of filesystems DerpOS cannot mount are named: BitLocker in partition 1, APFS in partition 2
    let det = r.work.join("detect.img");
    let _ = fs::copy(&r.udisk, &det);
    {
        let mut img = fs::OpenOptions::new().read(true).write(true).open(&det).unwrap_or_else(|e| fatal(&format!("detect.img: {e}")));
        let mut entries = vec![0u8; 512];
        let _ = img.seek(SeekFrom::Start(2 * 512));
        let _ = img.read_exact(&mut entries);
        let starts: Vec<u64> = (0..2).map(|i| u64_at(&entries, 128 * i + 32)).collect();
        let _ = img.seek(SeekFrom::Start(starts[0] * 512 + 3));
        let _ = img.write_all(b"-FVE-FS-");
        let _ = img.seek(SeekFrom::Start(starts[1] * 512 + 32));
        let _ = img.write_all(b"NXSB");
    }
    let od = r.boot(r.ide("detect.img", false), steps!["lsblk", "mount d0p1", "mount d0p2"]);
    r.check("lsblk names BitLocker and APFS", od[0].contains("BitLocker") && od[0].contains("APFS"));
    r.check("mount explains an unsupported volume", od[2].contains("APFS") && od[2].contains("not supported yet"));
}

fn g_fs_ext4(r: &mut R) {
    if let Some(image) = r.image.clone() {
        image_tests(r, &image, "ext4");
    }
}

fn g_fs_ntfs(r: &mut R) {
    if let Some(image) = r.image.clone() {
        image_tests(r, &image, "NTFS");
        ntfs_range_tests(r, &image);
    }
}

fn g_sound(r: &mut R) {
    // the HDA card records into a WAV file; the pitch and length are measured
    let sound_boot = |r: &R, steps: Vec<Step>| -> (Outs, Option<(f64, f64, i32)>) {
        let wav = r.work.join("out.wav");
        let _ = fs::remove_file(&wav);
        let mut extra = sv!["-audiodev", format!("wav,id=snd0,path={}", wav.display()), "-device", "intel-hda", "-device", "hda-duplex,audiodev=snd0"];
        extra.extend(r.u());
        let o = r.boot(extra, steps);
        let m = if wav.exists() { measure(&wav) } else { None };
        (o, m)
    };
    let fmt = |m: &Option<(f64, f64, i32)>| m.map(|m| format!(" ({:.0} Hz, {:.2} s)", m.0, m.1)).unwrap_or_default();
    let (o, m) = sound_boot(r, steps!["sound", "beep 1000 300", "beep 5 5"]);
    r.check("sound card found", o[0].contains("HDA codec") && o[0].contains("output"));
    r.check(
        &format!("beep: 1000 Hz for 0.3 s{}", fmt(&m)),
        m.map(|m| (m.0 - 1000.0).abs() < 60.0 && (m.1 - 0.3).abs() < 0.08 && m.2 > 6000).unwrap_or(false),
    );
    r.check("bad beep arguments are reported", o[2].contains("usage: beep"));
    let (o, m) = sound_boot(r, steps!["mount d0p1", "play tone.wav", "play missing.wav"]);
    r.check(
        &format!("play: WAV file (22.05 kHz mono) at 800 Hz for 0.4 s{}", fmt(&m)),
        m.map(|m| (m.0 - 800.0).abs() < 60.0 && (m.1 - 0.4).abs() < 0.1).unwrap_or(false),
    );
    r.check("missing sound file is reported", o[2].contains("play: "));
}

fn g_process(r: &mut R) {
    let o = r.boot(
        r.u(),
        steps![
            "mount d0p1", "run demo.elf", "run demo.elf fault", "run demo.elf priv", "run demo.elf badptr", "run demo.elf memory",
            "run demo.elf count", "echo alive", "mount d0p1 -w", "run demo.elf copy hello.txt copy.txt", "cat copy.txt",
            "run demo.elf cat copy.txt", "run demo.elf cat missing.txt", "run demo.elf copy demo.elf two.elf", "run two.elf memory",
            "mount d0p1", "run demo.elf copy hello.txt no.txt", "mount d0p1 -w", "run demo.elf seek seek.txt", "run demo.elf libc",
            "run musl.elf a b", "run musl.elf ls /", "run musl.elf size hello.txt", "run musl.elf size nothing", "run musl.elf threads",
            "run musl.elf fork", "run musl.elf pipe", "run musl.elf bench", "run musl.elf signal", "mount d0p1 -w",
            "run demo.elf bigseek big.bin", "stat big.bin"
        ],
    );
    let mut extra = sv!["-cpu", "max"];
    extra.extend(r.u());
    let ov = r.boot(extra, steps!["mount d0p1", "run musl.elf avx"]);
    r.check("AVX registers survive task switches", ov[1].contains("avx: sums [2400000.0, 4800000.0, 7200000.0, 9600000.0]"));
    let ov = r.boot(r.u(), steps!["mount d0p1", "run musl.elf avx"]);
    r.check("without AVX the program notices", ov[1].contains("avx: not available"));
    let on = r.boot(
        r.u(),
        steps!["mount d0p1", "run nopie.elf a b", "run nopie.elf fork", "run nopie.elf threads", "run nopie.elf signal", "run nopie.elf ls /", "memmap", "memtest"],
    );
    if !on[1].contains("sum 55") {
        let t = format!("nopie output: {:?}", &on.0[..8]);
        r.say(t);
    }
    r.check(
        "program linked at a fixed address runs",
        on[1].contains("sum 55, args [\"nopie.elf\", \"a\", \"b\"]") && on[5].contains("NOPIE.ELF") && on[7].contains("memtest: OK"),
    );
    r.check(
        "fixed address program: fork, threads, signals",
        on[2].contains("child sees 99") && on[3].contains("joined 8002000") && on[4].contains("child ended by signal 15"),
    );
    r.check("memmap shows the reserved range", on[6].contains("is kept free"));
    r.check("program seeks", o[18].contains("seek OK"));
    r.check(
        "big file (3 MiB) written in pieces, patched, read back by range",
        o.all().any(|x| x.contains("bigseek OK")) && o.all().any(|x| x.contains("big.bin: file, 3145731 bytes")),
    );
    r.check("C library style system calls", o[19].contains("libc OK"));
    r.check("std program lists a directory", o[21].contains("file 18 HELLO.TXT") && o[21].contains("entries"));
    r.check("std program asks for file sizes", o[22].contains("hello.txt is 18 bytes") && o[23].contains("No such file"));
    r.check("std threads: spawn, join, mutex and channel", o[24].contains("threads: total 8002000 joined 8002000 seen [0, 1, 2, 3]"));
    r.check(
        "fork, wait and execve",
        has_all(&o[25], &["child sees 99", "parent value 1, waited true, status 7", "hello.txt is 18 bytes", "exec child finished true, status 0"]),
    );
    r.check("pipe, dup2, fork and exec", o[26].contains("pipe: got \"hello.txt is 18 bytes\", status 0") && o[26].contains("write without reader -1"));
    r.check(
        "signals: handler, default action, handler in a child",
        has_all(&o[28], &["signal: handler ran 2 times", "child ended by signal 15", "handler in the child, status 5"]),
    );
    let bench = o[27].lines().filter(|l| l.starts_with("bench:")).collect::<Vec<_>>().join("\n");
    r.say(bench);
    r.check("syscall benchmark runs", o[27].contains("bench: open+read"));
    r.check("Rust std program with musl", o[20].contains("sum 55") && o[20].contains("[\"musl.elf\", \"a\", \"b\"]"));
    r.check("program copies a file", o[9].contains("copied") && o[10].contains("Hello from FAT32"));
    r.check("program reads a file", o[11].contains("Hello from FAT32"));
    r.check("program sees a missing file", o[12].contains("cat failed"));
    r.check("program copies in several pieces", o[13].contains("copied") && o[14].contains("memory OK"));
    r.check("program cannot write a read-only volume", o[16].contains("copy failed"));
    r.check("user program", o[1].contains("Hello from user mode"));
    r.check("user cannot read kernel memory", o[2].contains("exception 14") && !o[2].contains("NOT STOPPED"));
    r.check("user cannot use cli", o[3].contains("exception 13") && !o[3].contains("NOT STOPPED"));
    r.check("system calls refuse bad input", o[4].contains("bad pointer refused") && o[4].contains("unknown call refused"));
    r.check("user memory", o[5].contains("memory OK"));
    r.check("sleep and exit code", o[6].contains("5 done") && o[6].contains("exit code 7"));
    r.check("system survives", o[7].contains("alive"));
}

fn g_process_bg(r: &mut R) {
    // a short sleep keeps the program alive for ps and kill; the notices are waited for, not slept for
    let ob = r.boot(
        r.u(),
        steps![
            "mount d0p1", "ps", "run musl.elf sleep 4 &", "ps", "kill 1", Step::U("[1] musl.elf finished", 30.0), "ps", "run musl.elf ls / &",
            Step::U("[2] musl.elf finished", 30.0), "ps", "kill 99", "echo alive"
        ],
    );
    let bgall: String = ob.all().cloned().collect();
    if !bgall.contains("exit code 130") {
        let t = format!("background output: {:?}", &ob.0[..12]);
        r.say(t);
    }
    r.check("background: nothing running at first", ob[1].contains("no programs in the background"));
    r.check(
        "background: started, listed, killed",
        has_all(&bgall, &["[1] started musl.elf", "running   musl.elf", "asked to end", "[1] musl.elf finished, exit code 130", "done (130)"]),
    );
    r.check(
        "background: its files are served at the prompt",
        has_all(&bgall, &["[2] started musl.elf", "file 18 HELLO.TXT", "[2] musl.elf finished"]),
    );
    let last_nonempty = ob.all().rev().find(|x| !x.is_empty()).cloned().unwrap_or_default();
    r.check("kill: unknown number refused, shell alive", bgall.contains("no such program") && last_nonempty.contains("alive"));
}

fn g_win(r: &mut R) {
    let owin = r.boot(
        r.u(),
        steps![
            "mount d0p1 -w", "run win.exe one \"two three\"", "cat WINOUT.TXT", "rm WINOUT.TXT", "run winstd.exe a b", "run winstd.exe size HELLO.TXT",
            "run winstd.exe copy HELLO.TXT W.TXT", "cat W.TXT", "rm W.TXT", "run winstd.exe threads 12", "run winstd.exe dll", "run winstd.exe dllimport",
            "run winstd.exe dllrt", "reg NTUSER.HIV", "run winstd.exe reg \"Sub One\" \"\""
        ],
    );
    r.check(
        "Windows program with Rust std and the MSVC runtime",
        owin[4].contains("sum 55, args [\"A\", \"B\"]")
            && owin[5].contains("HELLO.TXT is 18 bytes")
            && owin[6].contains("copied 18 bytes")
            && owin[7].contains("Hello from FAT32!")
            && owin[9].contains("threads 12: shared 71994000, joined 71994000, received 71994000")
            && owin[10].contains("dll: add 42, counter 101 102, greeting \"hello from a DLL\", missing null true")
            && owin[11].contains("dllimport: add 42")
            && owin[12].contains("dllrt: counter 101 102")
            && owin[13].contains("Answer = REG_DWORD    42 (0x2a)")
            && owin[14].contains("reg: status 0 kind 0 Greeting=\"Hello Registry\" missing 2 blob 0 kind 3 [1, 2, 3, 4, 5]")
            && owin[14].contains("reg: subkeys [\"Sub One\", \"Sub Two\"]"),
    );
    r.check(
        "Windows program: PE loaded, kernel32 calls, files",
        owin[1].contains("Hello from a Windows program")
            && owin[1].contains("command line: win.exe one \"two three\"")
            && owin[1].contains("HELLO.TXT has 18 bytes: Hello from FAT32!")
            && owin[1].contains("exit code 7")
            && owin[2].contains("written by a Windows program"),
    );
}

fn g_net(r: &mut R) {
    let web_port = r.web_port;
    let o = r.boot(netargs(), steps!["net", "ping 10.0.2.2", format!("http 10.0.2.2:{web_port} /index.html"), format!("http 10.0.2.2:{web_port} /big.txt")]);
    r.check("network card found", o[0].contains("e1000") && o[0].contains("link up"));
    r.check("address by DHCP", o[0].contains("(DHCP)") && o[0].contains("10.0.2.15"));
    r.check("ping gets answers", o[1].contains("4 of 4 answered"));
    r.check("web page over TCP", o[2].contains("200 OK") && o[2].contains("DerpOS TCP test OK"));
    let size: Option<u64> = o[3].match_indices('[').find_map(|(i, _)| {
        let rest = &o[3][i + 1..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() && rest[digits.len()..].starts_with(" bytes in all") { digits.parse().ok() } else { None }
    });
    r.check("large answer over TCP", size.map(|s| s >= 60000).unwrap_or(false));

    let ot2 = r.boot(netargs(), steps!["dhcp", format!("twoconn 10.0.2.2:{web_port} /big.txt")]);
    let two_ok = match ot2[1].split("two connections:").nth(1) {
        Some(rest) if ot2[1].contains("two connections:") => {
            let sizes: BTreeSet<&str> = rest.split(" bytes").next().unwrap_or("").trim().split(" and ").collect();
            sizes.len() == 1 && !ot2[1].contains("twoconn:")
        }
        _ => false,
    };
    if !two_ok {
        let t = format!("twoconn output: {:?}", ot2[1]);
        r.say(t);
    }
    r.check("two TCP connections at once", two_ok);
}

fn g_net_fetch(r: &mut R) {
    let web_port = r.web_port;
    let mut extra = r.u();
    extra.extend(netargs());
    let of = r.boot(
        extra,
        steps![
            "mount d0p1 -w", "dhcp", format!("fetch http://10.0.2.2:{web_port}/big.txt got.bin"), "ls",
            format!("fetch http://10.0.2.2:{web_port}/sub redir.txt"), "cat redir.txt",
            format!("fetch http://10.0.2.2:{web_port}/nothing.txt"), "fetch ftp://x/y"
        ],
    );
    r.check("fetch: downloads a file", of[2].contains("60750 bytes saved to got.bin") && of[3].contains("got.bin"));
    r.check("fetch: follows a redirect", of[5].contains("redirect target OK"));
    r.check("fetch: errors are reported", of[6].contains("answered 404") && of[7].contains("must start with http"));
}

fn g_net_virtio(r: &mut R) {
    let web_port = r.web_port;
    let ov2 = r.boot(
        sv!["-netdev", "user,id=n0", "-device", "virtio-net-pci,netdev=n0"],
        steps!["net", "ping 10.0.2.2", format!("http 10.0.2.2:{web_port} /big.txt")],
    );
    r.check("virtio-net: found, address by DHCP", ov2[0].contains("virtio-net") && ov2[0].contains("link up") && ov2[0].contains("10.0.2.15"));
    r.check("virtio-net: ping and a 60 KB page over TCP", ov2[1].contains("4 of 4 answered") && ov2[2].contains("bytes in all"));
}

fn g_crypto(r: &mut R) {
    let o = r.boot(vec![], steps!["selftest"]);
    r.check("checksum, compression and TLS crypto selftest", o[0].contains("selftest: 56 of 56 passed"));
}

fn g_gui_bgterm(r: &mut R) {
    let udisk = r.udisk.clone();
    let (ok, _) = r.gui(
        "gui",
        Some(&udisk),
        &["cmd:mount d0p1", "type:gui", "wait:2", "type:run musl.elf ls / &", "expect:[1] musl.elf finished", "type:ps", "expect:HELLO.TXT", "expect:done (0)"],
    );
    r.check("background program from the desktop terminal", ok);
}

fn g_gui_second(r: &mut R) {
    let (ok, _) = r.gui(
        "gui",
        None,
        &[
            "type:gui", "wait:2", "type:echo first", "wait:1", "move:40,785", "click", "wait:1", "move:40,705", "click", "wait:1", "type:echo second", "wait:1",
            "move:140,785", "click", "wait:1", "type:echo again", "wait:1", "expect:first", "expect:second", "expect:again",
        ],
    );
    r.check("desktop: a second terminal window", ok);
}

fn g_gui_launch(r: &mut R) {
    let udisk = r.udisk.clone();
    let (ok, _) = r.gui(
        "gui",
        Some(&udisk),
        &["cmd:mount d0p1", "type:gui", "wait:2", "move:850,390", "click", "wait:1", "click", "expect:Hello from Rust std on Windows"],
    );
    r.check("desktop: opening a program in the file browser runs it", ok);
}

fn g_gui_win(r: &mut R) {
    let udisk = r.udisk.clone();
    let (ok, _) = r.gui(
        "gui",
        Some(&udisk),
        &[
            "cmd:mount d0p1", "type:gui", "wait:2", "type:run winstd.exe gui", "wait:3", "move:200,194", "click", "wait:1", "move:150,246", "click", "wait:1",
            "type:hi", "wait:1", "move:160,270", "click", "wait:1", "move:400,130", "click", "wait:1", "type:q", "expect:buttons 1 edit \"hi\" checked 1",
        ],
    );
    r.check("desktop: a Windows program opens a window, gets clicks and keys", ok);
}

fn g_gui_bgout(r: &mut R) {
    let udisk = r.udisk.clone();
    let (ok, _) = r.gui(
        "gui",
        Some(&udisk),
        &[
            "cmd:mount d0p1", "type:gui", "wait:2", "type:run musl.elf sleep 2 &", "wait:1", "move:40,785", "click", "wait:1", "move:40,705", "click", "wait:1",
            "type:echo second", "expect:second", "expect:[1] musl.elf finished",
        ],
    );
    r.check("desktop: background output with a second terminal open", ok);
}

fn g_gui_block(r: &mut R) {
    let udisk = r.udisk.clone();
    // the program sleeps 15 s: the other terminal must answer meanwhile ("second" before "awake")
    let (ok, out) = r.gui(
        "gui",
        Some(&udisk),
        &[
            "cmd:mount d0p1", "type:gui", "wait:2", "type:run musl.elf sleep 15", "wait:1", "move:40,785", "click", "wait:1", "move:40,705", "click", "wait:1",
            "type:echo second", "expect:second", "expect:awake", "type:echo done", "expect:done",
        ],
    );
    let order = match (out.find("second"), out.find("awake")) {
        (Some(a), Some(b)) => a < b,
        _ => false,
    };
    r.check("desktop: a program in one terminal does not block another", ok && order);
}

fn g_gui_resize(r: &mut R) {
    let (ok, _) = r.gui(
        "gui",
        None,
        &[
            "type:gui", "wait:2", "type:help", "wait:1", "move:683,443", "down", "move:900,650", "move:1000,720", "up", "wait:1", "type:echo after resizing", "wait:1",
            "expect:after resizing",
        ],
    );
    r.check("desktop: terminal window can be resized", ok);
}

fn g_gui_dnd(r: &mut R) {
    // drag and drop in the desktop's file browser: drop note.txt on the folder box
    let (ok, out) = r.gui(
        "gui",
        None,
        &[
            "cmd:mount d0p1 -w", "cmd:write note.txt hello", "cmd:mkdir box", "type:gui", "wait:2", "move:850,228", "down", "move:850,200", "move:850,174", "up",
            "wait:1", "key:esc", "wait:1", "cmd:cat /box/note.txt", "expect:hello", "cmd:ls /", "expect:box",
        ],
    );
    let after = out.rsplit("derp> ls /").next().unwrap_or("");
    r.check("desktop file browser: drag and drop moves a file", ok && !after.contains("note.txt"));
}

fn g_gui_editor(r: &mut R) {
    // the desktop's text editor: open a file with the mouse, type, save with Ctrl+S
    let (ok, _) = r.gui(
        "gui",
        None,
        &[
            "cmd:mount d0p1 -w", "cmd:write note.txt hello", "type:gui", "wait:2", "move:850,210", "click", "wait:1", "click", "wait:1", "key:end", "key:shift-1",
            "key:home", "key:a", "key:b", "key:ctrl-s", "wait:1", "key:esc", "wait:1", "cmd:cat note.txt", "expect:abhello!",
        ],
    );
    r.check("desktop editor edits and saves a file", ok);
}

fn g_gui_rename(r: &mut R) {
    // renaming in the desktop's file browser: select a file, press Rename, append a letter, Enter
    let (ok, _) = r.gui(
        "gui",
        None,
        &[
            "cmd:mount d0p1 -w", "cmd:write note.txt hello", "type:gui", "wait:2", "move:850,210", "click", "wait:1", "move:1032,153", "click", "wait:1", "key:x",
            "key:ret", "wait:1", "key:esc", "wait:1", "cmd:cat note.txtx", "expect:hello", "cmd:ls", "expect:note.txtx",
        ],
    );
    r.check("desktop file browser renames a file", ok);
}

fn g_tls(r: &mut R) {
    // https: a local OpenSSL TLS 1.3 server with its own CA, which the kernel is told to trust
    let have = Command::new("openssl").arg("version").stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
    if !have {
        r.say("SKIP https (no openssl)".to_string());
        return;
    }
    let tls = r.work.join("tls");
    rmtree(&tls);
    let _ = fs::create_dir_all(&tls);
    let ossl = |a: &[&str]| {
        let out = Command::new("openssl")
            .args(a)
            .current_dir(&tls)
            .env("MSYS_NO_PATHCONV", "1")
            .env("TEMP", &r.tmp)
            .env("TMP", &r.tmp)
            .output()
            .unwrap_or_else(|e| fatal(&format!("openssl: {e}")));
        if !out.status.success() {
            fatal(&format!("openssl {a:?} failed: {}", String::from_utf8_lossy(&out.stderr)));
        }
    };
    let _ = fs::write(tls.join("ca.ext"), "basicConstraints=critical,CA:true\nkeyUsage=critical,keyCertSign\n");
    let _ = fs::write(tls.join("leaf.ext"), "subjectAltName=DNS:test.derpos\nbasicConstraints=critical,CA:false\n");
    ossl(&["ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", "ca.key"]);
    ossl(&[
        "req", "-new", "-x509", "-key", "ca.key", "-subj", "/CN=DerpOS test CA", "-days", "2", "-extensions", "v3_ca", "-addext", "basicConstraints=critical,CA:true",
        "-addext", "keyUsage=critical,keyCertSign", "-outform", "DER", "-out", "ca.der",
    ]);
    ossl(&["x509", "-inform", "DER", "-in", "ca.der", "-out", "ca.pem"]);
    ossl(&["ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", "leaf.key"]);
    ossl(&["req", "-new", "-key", "leaf.key", "-subj", "/CN=test.derpos", "-out", "leaf.csr"]);
    ossl(&["x509", "-req", "-in", "leaf.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "2", "-sha256", "-extfile", "leaf.ext", "-out", "leaf.pem"]);
    let _ = fs::write(tls.join("index.html"), "hello over TLS\r\n");
    let tport = free_port();
    let srv = Command::new("openssl")
        .args(["s_server", "-accept", &tport.to_string(), "-cert", "leaf.pem", "-key", "leaf.key", "-tls1_3", "-ciphersuites", "TLS_CHACHA20_POLY1305_SHA256", "-WWW", "-quiet"])
        .current_dir(&tls)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap_or_else(|e| fatal(&format!("openssl s_server: {e}")));
    let _srv = Qemu(srv); // killed when the group ends, also on an abort
    let tdisk = r.work.join("tls.img");
    let _ = fs::remove_file(&tdisk);
    r.tool_ok("mkdisk", &[s_(&tdisk), format!("CA.DER={}", tls.join("ca.der").display())]);
    // wait until the server accepts connections
    let give_up = Instant::now() + Duration::from_secs(10);
    while Instant::now() < give_up && TcpStream::connect(("127.0.0.1", tport)).is_err() {
        sleep(Duration::from_millis(50));
    }
    let mut extra = sv!["-cpu", "max"];
    extra.extend(r.ide("tls.img", false));
    extra.extend(netargs());
    let ot = r.boot(
        extra,
        steps![
            "mount d0p1", "dhcp", format!("https test.derpos@10.0.2.2:{tport} /index.html"), "trust CA.DER",
            format!("https test.derpos@10.0.2.2:{tport} /index.html"), format!("https other.derpos@10.0.2.2:{tport} /index.html")
        ],
    );
    r.check("https: unknown CA is refused", ot[2].contains("not signed by a trusted authority"));
    r.check("https: TLS 1.3 page with a trusted CA", ot[4].contains("hello over TLS"));
    r.check("https: wrong host name is refused", ot[5].contains("not for this host") && !ot[5].contains("hello over TLS"));
}

/// ext4 or NTFS from an image made by real Linux tools (mounted with snapshot=on, nothing is written back).
fn image_tests(r: &mut R, image: &Path, only: &str) {
    let args = r.ide_d1(&s_(image), true);
    for (part, fs_name, hello_sum, long_sum, umlaut_sum) in [("d0p2", "ext4", 1432, 2869, 3559), ("d0p1", "NTFS", 1486, 2923, 3613)] {
        if fs_name != only {
            continue;
        }
        let o = r.boot(
            args.clone(),
            steps![
                format!("mount {part}"), "sum hello.txt", "sum big.bin", "sum \"A long name with spaces.txt\"", "sum Grüße.txt", "sum dir/sub/deep.txt",
                "sum many/f299.txt", "ls many"
            ],
        );
        r.check(&format!("{fs_name}: mount"), o[0].contains(&format!("({fs_name}) read-only")));
        r.check(
            &format!("{fs_name}: sums"),
            o[1].contains(&format!("sum {hello_sum}"))
                && o[2].contains("5243657 bytes, sum 668735857")
                && o[3].contains(&format!("sum {long_sum}"))
                && o[4].contains(&format!("sum {umlaut_sum}"))
                && o[6].contains("sum 622"),
        );
        r.check(&format!("{fs_name}: 300 files listed"), o[7].matches(".txt").count() == 300);
        let o = r.boot(args.clone(), steps![format!("mount {part}"), "ls"]);
        r.check(&format!("{fs_name}: non-ASCII name listed"), o[1].contains("Grüße.txt"));
        if fs_name == "ext4" {
            let name = "Ünï €中文 😀.txt";
            let o = r.boot(args.clone(), steps![format!("mount {part} -w"), format!("write \"{name}\" Inhalt"), format!("mount {part}"), "ls", format!("cat \"{name}\"")]);
            r.check("ext4: non-ASCII name round-trip", o[3].contains(&format!("  {name}\n")) && o[4].contains("Inhalt\n"));
            // native positional I/O: across a block boundary, a gap (hole), cut and grow, in place inside a big file
            let rt = r.boot(
                args.clone(),
                steps![
                    format!("mount {part} -w"), "write rt.bin 0123456789", "poke rt.bin 4090 ABCDEFGHIJKL", "peek rt.bin 4088 14", "poke rt.bin 20000 XY",
                    "stat rt.bin", "peek rt.bin 19998 4", "truncate rt.bin 4093", "peek rt.bin 4088 16", "truncate rt.bin 9000", "sum rt.bin",
                    "poke big.bin 8190 ABCDEFGH", "peek big.bin 8188 12", "stat big.bin", format!("mount {part}"), "sum rt.bin", "peek big.bin 8188 12"
                ],
            );
            r.check("ext4: poke across a block boundary", rt[3].contains("41 42 43 44 45 46 47 48 49 4a 4b 4c"));
            r.check("ext4: poke past the end leaves a gap of zeros", rt[5].contains("file, 20002 bytes") && rt[6].contains("00 00 58 59"));
            r.check(
                "ext4: truncate cuts, truncate grows with zeros",
                rt[8].contains("41 42 43") && !rt[8].contains("44 45") && rt[10].contains("9000 bytes, sum 733"),
            );
            r.check("ext4: poke inside a big file keeps its size", rt[12].contains("41 42 43 44 45 46 47 48") && rt[13].contains("file, 5243657 bytes"));
            // seven separate extents (the tree gets a leaf block), cut back below that, remount
            let o = r.boot(
                args.clone(),
                steps![
                    format!("mount {part} -w"), "write ms.bin a", "poke ms.bin 4096 B", "poke ms.bin 12288 C", "poke ms.bin 20480 D", "poke ms.bin 28672 E",
                    "poke ms.bin 36864 F", "poke ms.bin 45056 G", "sum ms.bin", "truncate ms.bin 20000", "sum ms.bin", "truncate ms.bin 100", "sum ms.bin",
                    format!("mount {part}"), "sum ms.bin"
                ],
            );
            r.check("ext4: file with several extents", o[8].contains("45057 bytes, sum 518"));
            r.check("ext4: truncating a file with several extents", o[10].contains("20000 bytes, sum 240") && o[12].contains("100 bytes, sum 107"));
            r.check("ext4: several-extent changes survive a remount", o[14].contains("100 bytes, sum 107"));
            r.check(
                "ext4: positional changes survive a remount",
                rt[15].contains("9000 bytes, sum 733") && rt[16].contains("41 42 43 44 45 46 47 48"),
            );
        }
    }
}

/// Positional I/O on NTFS (a copy of the Linux made image, checked from outside after the writes): resident files that
/// stay in the record or move out, fragmented files, gaps, shrinking and growing again, remount.
fn ntfs_range_tests(r: &mut R, image: &Path) {
    let ntfs_start = {
        let mut f = fs::File::open(image).unwrap_or_else(|e| fatal(&format!("{}: {e}", image.display())));
        let mut b = [0u8; 128];
        let _ = f.seek(SeekFrom::Start(1024));
        let _ = f.read_exact(&mut b);
        u64_at(&b, 32)
    };
    let Some(mut vol) = Ntfs::open(image, ntfs_start) else { fatal("cannot read the NTFS volume of the image") };
    let hello = vol.root_file("hello.txt").unwrap_or_else(|| fatal("hello.txt not found in the NTFS image"));
    let big = vol.root_file("big.bin").unwrap_or_else(|| fatal("big.bin not found in the NTFS image"));
    let nimg = r.work.join("ntfsrange.img");
    let _ = fs::copy(image, &nimg);
    let mut model: Vec<(String, Vec<u8>)> = vec![("hello.txt".into(), hello), ("big.bin".into(), big)];
    let mut ops: Vec<String> = vec!["mount d0p1 -w".into()];
    let mut marks: Vec<Option<String>> = vec![None];

    fn find<'a>(model: &'a mut Vec<(String, Vec<u8>)>, name: &str) -> &'a mut Vec<u8> {
        &mut model.iter_mut().find(|(n, _)| n == name).unwrap().1
    }
    struct Rec<'a> {
        model: &'a mut Vec<(String, Vec<u8>)>,
        ops: &'a mut Vec<String>,
        marks: &'a mut Vec<Option<String>>,
    }
    impl Rec<'_> {
        fn mk(&mut self, name: &str, text: &str) {
            let mut d = text.as_bytes().to_vec();
            d.push(b'\n');
            match self.model.iter_mut().find(|(n, _)| n == name) {
                Some(e) => e.1 = d,
                None => self.model.push((name.to_string(), d)),
            }
            self.ops.push(format!("write {name} {text}"));
            self.marks.push(None);
        }
        fn poke(&mut self, name: &str, off: usize, text: &str) {
            let m = find(self.model, name);
            if m.len() < off {
                m.resize(off, 0);
            }
            if m.len() < off + text.len() {
                m.resize(off + text.len(), 0);
            }
            m[off..off + text.len()].copy_from_slice(text.as_bytes());
            self.ops.push(format!("poke {name} {off} {text}"));
            self.marks.push(Some(format!("wrote {} bytes at {off}", text.len())));
        }
        fn trunc(&mut self, name: &str, n: usize) {
            find(self.model, name).resize(n, 0);
            self.ops.push(format!("truncate {name} {n}"));
            self.marks.push(Some("is now".to_string()));
        }
    }
    let mut rec = Rec { model: &mut model, ops: &mut ops, marks: &mut marks };
    // resident: in the record, with a gap, shorter, longer
    rec.mk("r1.txt", "hello");
    rec.poke("r1.txt", 2, "XY");
    rec.poke("r1.txt", 10, "Q");
    rec.trunc("r1.txt", 3);
    rec.trunc("r1.txt", 20);
    // resident that outgrows its record: a gap, then bytes across a cluster boundary, then the head
    rec.mk("r2.txt", "hello");
    rec.poke("r2.txt", 5000, "TAIL");
    rec.poke("r2.txt", 4090, "ACROSS-BOUNDARY");
    rec.poke("r2.txt", 0, "H");
    // an existing resident file from Linux tools becomes a file of clusters through a plain extension
    rec.poke("hello.txt", 0, "J");
    rec.poke("hello.txt", 9000, "END");
    // a file of clusters: grows, is cut short, is extended again (what was cut off must read as zeros), emptied
    rec.mk("c.bin", "start");
    rec.poke("c.bin", 20000, "AAAAAAAAAAAAAAAAAAAAAAAA");
    rec.trunc("c.bin", 100);
    rec.trunc("c.bin", 30000);
    rec.poke("c.bin", 8190, "CROSS");
    rec.trunc("c.bin", 0);
    rec.poke("c.bin", 0, "Z");
    rec.mk("d.bin", "start");
    rec.poke("d.bin", 20000, "AAAAAAAAAAAAAAAAAAAAAAAA");
    rec.trunc("d.bin", 100);
    rec.trunc("d.bin", 30000);
    rec.poke("d.bin", 8190, "CROSS");
    rec.poke("d.bin", 29990, "TAIL-TAIL-TAIL-TAIL");
    // two files that grow in turns: many fragments
    for name in ["a.bin", "b.bin"] {
        rec.mk(name, "x");
        rec.poke(name, 5000, name);
    }
    for i in 1..8 {
        for name in ["a.bin", "b.bin"] {
            rec.poke(name, 4096 * (1 + i) + 100, &format!("{name}-{i}-"));
        }
    }
    rec.poke("a.bin", 8092, &"inside-over-bound-".repeat(8));
    // a long gap
    rec.mk("g.bin", "g");
    rec.poke("g.bin", 1000000, "END-OF-GAP");
    rec.poke("g.bin", 500000, "middle");
    // a file made by Linux tools: in place, across its clusters, past its end, cut short
    rec.poke("big.bin", 4090, "in-place-across-cluster");
    rec.poke("big.bin", 1048570, "MiB");
    let blen = find(rec.model, "big.bin").len();
    rec.poke("big.bin", blen + 5000, "past-the-end");
    let names: Vec<String> = model.iter().map(|(n, _)| n.clone()).collect();
    ops.push("umount".into());
    let o = r.boot(r.ide_d1(&base(&nimg), false), ops.iter().map(|s| Step::C(s.clone())).collect());
    r.check("NTFS positional writes ran", marks.iter().enumerate().all(|(i, m)| m.as_ref().map(|m| o[i].contains(m.as_str())).unwrap_or(true)));
    let mut targs = vec![s_(&nimg), ntfs_start.to_string(), String::new()];
    for n in &names {
        let d = &model.iter().find(|(x, _)| x == n).unwrap().1;
        targs.push(format!("file:{n}={}:{}", d.len(), sha_hex(d)));
    }
    let (code, out, err) = r.tool("ntfs-check", &targs);
    let t = format!("{} {}", last_chars(&out, 600), last_chars(&err, 300));
    r.say(t);
    r.check(
        "NTFS positional writes: structure, sizes and content checked from outside",
        code == 0 && out.matches("NTFS FILE OK").count() == names.len(),
    );

    // the kernel reads it back by ranges after a remount
    let mut reads: Vec<(String, i64, usize)> = Vec::new();
    for n in &names {
        let size = model.iter().find(|(x, _)| x == n).unwrap().1.len() as i64;
        let mut offsets: BTreeSet<i64> = [0, (size - 70).max(0), 4090, 4096 * 3 - 5, size - 1, size].into_iter().collect();
        if size <= 70000 {
            let mut k = 0;
            while k < size {
                offsets.insert(k);
                k += 4096;
            }
        }
        for off in offsets {
            reads.push((n.clone(), off, 64));
        }
        reads.push((n.clone(), size + 10, 8)); // beyond the end
    }
    let mut st: Vec<String> = vec!["mount d0p1".into()];
    st.extend(reads.iter().map(|(n, off, ln)| format!("peek {n} {off} {ln}")));
    st.extend(names.iter().map(|n| format!("stat {n}")));
    let o = r.boot(
        r.ide_d1(&base(&nimg), true),
        st.iter().map(|s| Step::C(s.clone())).collect(),
    );
    let mut good = true;
    for (i, (n, off, ln)) in reads.iter().enumerate() {
        let m = &model.iter().find(|(x, _)| x == n).unwrap().1;
        let from = (*off).max(0) as usize;
        let want: &[u8] = if from >= m.len() { &[] } else { &m[from..(from + ln).min(m.len())] };
        let got = hexbytes(&o[1 + i]);
        if got != want {
            good = false;
            let t = format!("peek mismatch {n} {off} {:?} {:?}", &got[..got.len().min(40)], &want[..want.len().min(40)]);
            r.say(t);
        }
    }
    r.check("NTFS read_at: ranges over clusters, fragments, gaps and the end", good);
    r.check(
        "NTFS stat sizes",
        names.iter().enumerate().all(|(i, n)| o[1 + reads.len() + i].contains(&format!("file, {} bytes", model.iter().find(|(x, _)| x == n).unwrap().1.len()))),
    );
}


// ---------------------------------------------------------------------------------------------------------------
// the runner

struct Shared {
    root: PathBuf,
    build: PathBuf,
    base_work: PathBuf,
    image: Option<PathBuf>,
    qemu_dir: PathBuf,
    tmp: PathBuf,
    web_port: u16,
    udisk: PathBuf,
}

struct Done {
    lines: Vec<String>,
    names: Vec<String>,
    failures: Vec<String>,
    secs: f64,
    aborted: bool,
}

fn norm_name(n: &str) -> &str {
    n.rfind(" (").map(|i| &n[..i]).unwrap_or(n)
}

fn usage() -> i32 {
    eprintln!("usage: derptool regress [--jobs N] [--only group[,group...]] [--list] [--skip-heavy] [build dir] [work dir] [linuxwin.img]");
    2
}

/// A group is selected by its name or by the beginning of it up to a dash (`fs` selects fs-fat, fs-ntfs, ...).
fn selected(g: &Group, only: &[String]) -> bool {
    only.iter().any(|o| g.name == o || (g.name.starts_with(o.as_str()) && g.name[o.len()..].starts_with('-')))
}

fn run_group(sh: &Shared, g: &Group, idx: usize) -> Done {
    let t0 = Instant::now();
    let work = sh.base_work.join(format!("g{idx:02}-{}", g.name));
    rmtree(&work);
    let _ = fs::create_dir_all(&work);
    if g.needs & COPY != 0 {
        if let Err(e) = fs::copy(&sh.udisk, work.join("user.img")) {
            fatal(&format!("cannot copy the demo stick: {e}"));
        }
    }
    let mut r = R {
        name: g.name,
        root: sh.root.clone(),
        build: sh.build.clone(),
        work,
        base_work: sh.base_work.clone(),
        image: sh.image.clone(),
        qemu_dir: sh.qemu_dir.clone(),
        tmp: sh.tmp.clone(),
        web_port: sh.web_port,
        udisk: sh.udisk.clone(),
        esp_ready: std::cell::Cell::new(false),
        lines: Vec::new(),
        names: Vec::new(),
        failures: Vec::new(),
    };
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (g.run)(&mut r)));
    let aborted = res.is_err();
    if aborted {
        r.lines.push(format!("FAIL group {} aborted", g.name));
        r.failures.push(format!("group {} aborted", g.name));
    }
    Done { lines: r.lines, names: r.names, failures: r.failures, secs: t0.elapsed().as_secs_f64(), aborted }
}

pub fn run(args: &[String]) -> i32 {
    let mut jobs = 4usize;
    let mut only: Vec<String> = Vec::new();
    let mut list = false;
    let mut skip_heavy = false;
    let mut pos: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        let mut value = |name: &str| -> Option<String> {
            if let Some(v) = a.strip_prefix(&format!("{name}=")) {
                return Some(v.to_string());
            }
            if a == name {
                i += 1;
                return args.get(i).cloned();
            }
            None
        };
        if a == "--list" {
            list = true;
        } else if a == "--skip-heavy" {
            skip_heavy = true;
        } else if a == "--jobs" || a.starts_with("--jobs=") {
            match value("--jobs").and_then(|v| v.parse::<usize>().ok()).filter(|&n| n > 0) {
                Some(n) => jobs = n,
                None => return usage(),
            }
        } else if a == "--only" || a.starts_with("--only=") {
            match value("--only") {
                Some(v) => only.extend(v.split(',').filter(|s| !s.is_empty()).map(|s| s.to_string())),
                None => return usage(),
            }
        } else if a.starts_with("--") {
            return usage();
        } else {
            pos.push(a.clone());
        }
        i += 1;
    }
    if list {
        for g in GROUPS {
            println!("{}{}", g.name, if g.heavy { "  (heavy)" } else { "" });
            for c in g.checks {
                println!("    {c}");
            }
        }
        return 0;
    }
    for o in &only {
        if !GROUPS.iter().any(|g| selected(g, std::slice::from_ref(o))) {
            eprintln!("regress: unknown group {o} (see --list)");
            return 2;
        }
    }
    let chosen: Vec<usize> = (0..GROUPS.len())
        .filter(|&k| (only.is_empty() || selected(&GROUPS[k], &only)) && !(skip_heavy && GROUPS[k].heavy))
        .collect();

    let root = project_root();
    let tmp = root.join(".scratch").join("tmp");
    let _ = fs::create_dir_all(&tmp);
    let arg = |i: usize| pos.get(i).filter(|a| a.as_str() != "-").cloned();
    let build = match arg(0) {
        Some(b) => clean(Path::new(&b)),
        None => root.join("build-rs"),
    };
    let work = match arg(1) {
        Some(w) => clean(Path::new(&w)),
        None => {
            let out = Command::new("git").arg("-C").arg(&root).args(["branch", "--show-current"]).output();
            let name: String = out
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_default()
                .chars()
                .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
                .collect();
            let w = root.join(".regress").join(if name.is_empty() { "detached".to_string() } else { name });
            rmtree(&w);
            let _ = fs::create_dir_all(&w);
            w
        }
    };
    let _ = fs::create_dir_all(&work);
    let image = arg(2).map(|i| clean(Path::new(&i)));
    let qemu_dir = PathBuf::from(std::env::var("QEMU_DIR").unwrap_or_else(|_| r"F:\qemu".to_string()));
    let t_all = Instant::now();

    // groups that need the Linux made image are skipped without one
    let mut skipped: Vec<&str> = Vec::new();
    let chosen: Vec<usize> = chosen
        .into_iter()
        .filter(|&k| {
            let ok = GROUPS[k].needs & IMAGE == 0 || image.is_some();
            if !ok {
                skipped.push(GROUPS[k].name);
            }
            ok
        })
        .collect();
    let needs = chosen.iter().fold(0u8, |a, &k| a | GROUPS[k].needs);

    // the kernel: built with kernel\build.bat when the build dir has none yet
    let efi = build.join("esp").join("EFI").join("BOOT").join("BOOTX64.EFI");
    if !efi.exists() {
        println!("building the kernel into {}", build.display());
        let script = root.join("kernel").join(if cfg!(windows) { "build.bat" } else { "build.sh" });
        let st = command(&script, &tmp).env("OUT", &build).current_dir(root.join("kernel")).stdout(Stdio::null()).status();
        if !matches!(st, Ok(s) if s.success()) || !efi.exists() {
            fatal("the kernel build failed");
        }
    }

    // the programs and the demo stick the file and sound tests use
    let udisk = work.join("user.img");
    if needs & (PROGS | COPY) != 0 {
        prepare_programs(&root, &tmp, &work, &udisk);
    }
    // a web server on the loopback; QEMU's user network reaches it as 10.0.2.2
    let mut web_port = 0;
    if needs & WEB != 0 {
        let www = work.join("www");
        let _ = fs::create_dir_all(www.join("sub"));
        let _ = fs::write(www.join("index.html"), "DerpOS TCP test OK\r\n");
        // 60750 bytes: the Python test wrote its text files with CRLF on Windows
        let _ = fs::write(www.join("big.txt"), format!("{}\r\n", "x".repeat(79)).repeat(750));
        let _ = fs::write(www.join("sub").join("index.html"), "redirect target OK\r\n");
        web_port = serve(www);
    }
    let sh = Shared { root, build, base_work: work, image, qemu_dir, tmp, web_port, udisk };

    // longest groups first
    let mut queue: Vec<usize> = chosen.clone();
    queue.sort_by_key(|&k| GROUPS[k].weight);
    let queue = Mutex::new(queue);
    let done: Mutex<Vec<Option<Done>>> = Mutex::new((0..GROUPS.len()).map(|_| None).collect());
    let workers = jobs.min(chosen.len()).max(1);
    std::thread::scope(|s| {
        for w in 0..workers {
            let (sh, queue, done) = (&sh, &queue, &done);
            let _ = std::thread::Builder::new().name(format!("group-w{w}")).spawn_scoped(s, move || {
                loop {
                    let k = match queue.lock().unwrap_or_else(|e| e.into_inner()).pop() {
                        Some(k) => k,
                        None => break,
                    };
                    let d = run_group(sh, &GROUPS[k], k);
                    eprintln!("[{}] {} checks, {:.1} s{}", GROUPS[k].name, d.names.len(), d.secs, if d.failures.is_empty() { "" } else { ", FAILED" });
                    done.lock().unwrap_or_else(|e| e.into_inner())[k] = Some(d);
                }
            });
        }
    });

    // the results in the fixed order of the group list
    let done = done.into_inner().unwrap_or_else(|e| e.into_inner());
    let mut failures: Vec<String> = Vec::new();
    for (k, d) in done.iter().enumerate() {
        let Some(d) = d else { continue };
        for l in &d.lines {
            println!("{l}");
        }
        failures.extend(d.failures.iter().cloned());
        if !d.aborted {
            for n in &d.names {
                let known = GROUPS[k].checks.iter().any(|c| *c == n || norm_name(c) == norm_name(n) || c.starts_with(n.as_str()));
                if !known {
                    eprintln!("regress: check \"{n}\" of group {} is missing in its list (--list)", GROUPS[k].name);
                }
            }
        }
    }
    for s in &skipped {
        println!("SKIP group {s} (no image given)");
    }
    eprintln!("regress: {:.0} s with {workers} concurrent groups", t_all.elapsed().as_secs_f64());
    println!("{} {}", if failures.is_empty() { "all passed" } else { "FAILURES:" }, failures.join(", "));
    if failures.is_empty() { 0 } else { 1 }
}

/// Builds the guest programs and makes the demo stick (user.img) of the shared work dir.
fn prepare_programs(root: &Path, tmp: &Path, work: &Path, udisk: &Path) {
    let nopie_dir = work.join("nopie");
    std::thread::scope(|s| {
        s.spawn(|| cargo_build(root, tmp, "user-std", &[]));
        s.spawn(|| {
            cargo_build(
                root,
                tmp,
                "user-std",
                &[
                    ("CARGO_TARGET_DIR", s_(&nopie_dir)),
                    ("RUSTFLAGS", "-C target-feature=+crt-static -C relocation-model=static -C linker=rust-lld -C link-self-contained=yes -C link-arg=-no-pie".to_string()),
                ],
            )
        });
        s.spawn(|| cargo_build(root, tmp, "user-win", &[]));
        s.spawn(|| cargo_build(root, tmp, "user-winstd", &[]));
        s.spawn(|| cargo_build(root, tmp, "user-windll", &[]));
    });
    let demo = root.join("user").join("target").join("x86_64-unknown-none").join("release").join("demo");
    let musl = root.join("user-std").join("target").join("x86_64-unknown-linux-musl").join("release").join("hello-std");
    let nopie = nopie_dir.join("x86_64-unknown-linux-musl").join("release").join("hello-std");
    let winexe = root.join("user-win").join("target").join("x86_64-pc-windows-msvc").join("release").join("hello-win.exe");
    let winstd = root.join("user-winstd").join("target").join("release").join("hello-winstd.exe");
    let testdll = root.join("user-windll").join("target").join("x86_64-pc-windows-msvc").join("release").join("testdll.dll");
    // a WAV file for the sound test: 0.4 s of 800 Hz at 22050 Hz, mono, 16 bit
    let tone = work.join("tone.wav");
    {
        let frames = (22050.0 * 0.4) as usize;
        let mut pcm = Vec::new();
        for i in 0..frames {
            let v = (12000.0 * (2.0 * std::f64::consts::PI * 800.0 * i as f64 / 22050.0).sin()) as i16;
            pcm.extend(v.to_le_bytes());
        }
        let mut w = b"RIFF".to_vec();
        w.extend((36 + pcm.len() as u32).to_le_bytes());
        w.extend(b"WAVEfmt ");
        w.extend(16u32.to_le_bytes());
        w.extend(1u16.to_le_bytes());
        w.extend(1u16.to_le_bytes());
        w.extend(22050u32.to_le_bytes());
        w.extend((22050u32 * 2).to_le_bytes());
        w.extend(2u16.to_le_bytes());
        w.extend(16u16.to_le_bytes());
        w.extend(b"data");
        w.extend((pcm.len() as u32).to_le_bytes());
        w.extend(pcm);
        fs::write(&tone, w).unwrap_or_else(|e| fatal(&format!("cannot write tone.wav: {e}")));
    }
    let _ = fs::remove_file(udisk);
    let _ = fs::write(work.join("s.sh"), "# a test script\nset WHO=world\n\necho hello $WHO\necho ${WHO}wide | rev\n");
    let _ = fs::write(work.join("r.sh"), "source R.SH\n");
    let exe = std::env::current_exe().unwrap_or_else(|_| fatal("cannot find derptool itself"));
    let out = command(&exe, tmp)
        .arg("mkdisk")
        .args([
            s_(udisk),
            format!("DEMO.ELF={}", demo.display()),
            format!("MUSL.ELF={}", musl.display()),
            format!("NOPIE.ELF={}", nopie.display()),
            format!("TONE.WAV={}", tone.display()),
            format!("WIN.EXE={}", winexe.display()),
            format!("WINSTD.EXE={}", winstd.display()),
            format!("TESTDLL.DLL={}", testdll.display()),
            format!("OTHER.DLL={}", testdll.display()),
            format!("NTUSER.HIV={}", root.join("tools").join("fixtures").join("derptest.hiv").display()),
            format!("S.SH={}", work.join("s.sh").display()),
            format!("R.SH={}", work.join("r.sh").display()),
        ])
        .output()
        .unwrap_or_else(|e| fatal(&format!("cannot run mkdisk: {e}")));
    if !out.status.success() {
        fatal(&format!("mkdisk failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
}

