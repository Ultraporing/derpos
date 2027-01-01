//! GPT and MBR partition tables, also on disks with 4096-byte sectors.

pub mod gpt;

use crate::block::{self, BlockDevice, Result};
use crate::sync::Mutex;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// Write counts of the volumes (`Volume::writes`). Volumes that share a slot only forget more often.
static WRITES: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];

const APFS: &str = "APFS (macOS)";

/// A partition. All sector numbers are relative to its start.
#[derive(Clone)]
pub struct Volume {
    device: Arc<dyn BlockDevice>,
    start: u64,
    pub sectors: u64,
    pub disk: usize,
    pub number: usize,
    pub kind: &'static str,
    /// GPT: the partition's unique GUID as stored; MBR: the 4 bytes of the disk signature, then zeros.
    pub unique: [u8; 16],
    /// GPT only (`None` on MBR and on disks without a table): the partition name as stored, not yet checked.
    pub gpt_name: Option<String>,
    /// `BlockDevice::losses` as this volume last saw it (shared by its clones).
    seen: Arc<AtomicU64>,
}

fn seen_now(device: &Arc<dyn BlockDevice>) -> Arc<AtomicU64> {
    Arc::new(AtomicU64::new(device.losses()))
}

impl Volume {
    /// A volume of `sectors` zeroed sectors in memory, for self tests.
    pub fn in_memory(sectors: usize) -> Volume {
        let device = crate::cache::ram(sectors);
        let (start, disk, number, unique, gpt_name) = (0, 99, 1, [0; 16], None);
        let seen = seen_now(&device);
        Volume { device, start, sectors: sectors as u64, disk, number, kind: "memory", unique, gpt_name, seen }
    }

    fn write_count(&self) -> &'static AtomicU64 {
        let mixed =
            (self.disk as u64).wrapping_mul(31).wrapping_add(self.start.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40);
        &WRITES[(mixed % WRITES.len() as u64) as usize]
    }

    /// How often this volume was written to. What a driver remembered about a file before a write may be stale:
    /// another mount of the volume (also one without a claim, such as the drive of `dos -a`) may have written.
    pub fn writes(&self) -> u64 {
        self.write_count().load(Ordering::Acquire)
    }

    /// The first sector on the disk (in 512-byte sectors).
    pub fn start(&self) -> u64 {
        self.start
    }

    /// The containers among `identify`'s that no file system driver may be given.
    pub fn foreign(&self) -> Option<&'static str> {
        self.identify().filter(|&what| what != APFS)
    }

    /// Names a filesystem or container that is not a plain file system, from its signature.
    pub fn identify(&self) -> Option<&'static str> {
        let sector = |n: u64| {
            let mut buffer = [0u8; 512];
            self.read(n, &mut buffer).ok().map(|()| buffer)
        };
        let first = sector(0)?;
        if crate::bitlocker::is_bitlocker(&first) {
            return Some("BitLocker (encrypted Windows volume: unlock)");
        }
        if &first[3..7] == b"ReFS" {
            return Some("ReFS (Windows, not supported)");
        }
        if &first[0..6] == b"LUKS\xba\xbe" {
            return Some("LUKS (encrypted Linux volume: unlock)");
        }
        if &first[32..36] == b"NXSB" {
            return Some(APFS);
        }
        if let Some(second) = sector(1)
            && &second[0..8] == b"LABELONE"
        {
            return Some("LVM (Linux volume manager, not supported)");
        }
        if let Some(swap) = sector(7)
            && &swap[502..512] == b"SWAPSPACE2"
        {
            return Some("Linux swap");
        }
        None
    }

    fn check(&self, lba: u64, len: usize) -> Result<()> {
        let count = (len / 512) as u64;
        if lba >= self.sectors || count > self.sectors - lba {
            return Err("access past the end of the volume");
        }
        Ok(())
    }
    pub fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        self.check(lba, buf.len())?;
        self.device.read(self.start + lba, buf)
    }
    /// Several reads at once (`BlockDevice::read_many`); sector numbers relative to the partition, each checked.
    pub fn read_many(&self, requests: &mut [block::Request<'_>]) {
        let mut inner = Vec::with_capacity(requests.len());
        let mut placed = Vec::with_capacity(requests.len());
        for (i, r) in requests.iter_mut().enumerate() {
            r.result = self.check(r.lba, r.buf.len());
            if r.result.is_ok() {
                inner.push(block::Request::new(self.start + r.lba, core::mem::take(&mut r.buf)));
                placed.push(i);
            }
        }
        self.device.read_many(&mut inner);
        for (r, i) in inner.into_iter().zip(placed) {
            requests[i].result = r.result;
            requests[i].buf = r.buf;
        }
    }
    pub fn write(&self, lba: u64, buf: &[u8]) -> Result<()> {
        self.check(lba, buf.len())?;
        self.write_count().fetch_add(1, Ordering::AcqRel); // before the write: a failed one may have changed things
        self.device.write(self.start + lba, buf)
    }
    /// The same partition seen through another device (an unlocked, decrypted view).
    pub fn viewed_through(&self, device: Arc<dyn BlockDevice>, kind: &'static str) -> Volume {
        let sectors = device.sector_count();
        Volume { device, start: 0, sectors, kind, ..self.clone() }
    }
    /// Flushes the disk. Also an error, once, when writes may have been lost since this volume's last flush, even if
    /// another volume or the disk's cache was told first.
    pub fn flush(&self) -> Result<()> {
        let result = self.device.flush();
        let losses = self.device.losses();
        let before = self.seen.swap(losses, Ordering::AcqRel);
        result?;
        if losses != before { Err("I/O error: earlier writes may be lost") } else { Ok(()) }
    }
    /// The volume for a new mount or use: it hears of losses from now on, not of old ones.
    pub fn anew(&self) -> Volume {
        Volume { seen: seen_now(&self.device), ..self.clone() }
    }
    /// `flush` for a view through this volume, whose own `Volume` looks at the losses.
    pub fn flush_disk(&self) -> Result<()> {
        self.device.flush()
    }
    pub fn losses(&self) -> u64 {
        self.device.losses()
    }
    /// Opens the write lock of a `readonly` build for part of this volume.
    pub fn allow_writes(&self, first: u64, count: u64) {
        if self.check(first, (count * 512) as usize).is_ok() {
            self.device.allow_writes(self.start + first, count);
        }
    }
}

/// `device` (sectors of 1, 2 or 4 KiB) seen with 512-byte sectors.
pub fn as_512(device: Arc<dyn BlockDevice>) -> Arc<dyn BlockDevice> {
    let native = device.sector_size();
    if native == 512 { device } else { Arc::new(Emulated { device, native, writing: Mutex::new(()) }) }
}

/// A disk with larger sectors as one with 512-byte sectors, so that the
/// filesystems need not care. Writes read and rewrite the sectors around them.
struct Emulated {
    device: Arc<dyn BlockDevice>,
    native: usize,
    writing: Mutex<()>,
}

impl BlockDevice for Emulated {
    fn sector_size(&self) -> usize {
        512
    }
    fn sector_count(&self) -> u64 {
        self.device.sector_count() * (self.native / 512) as u64
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        let (first, skip) = (lba * 512 / self.native as u64, (lba * 512 % self.native as u64) as usize);
        let mut data = alloc::vec![0; (skip + buf.len()).div_ceil(self.native) * self.native];
        self.device.read(first, &mut data)?;
        buf.copy_from_slice(&data[skip..skip + buf.len()]);
        Ok(())
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<()> {
        let _guard = self.writing.lock();
        let (first, skip) = (lba * 512 / self.native as u64, (lba * 512 % self.native as u64) as usize);
        let mut data = alloc::vec![0; (skip + buf.len()).div_ceil(self.native) * self.native];
        if skip != 0 || buf.len() % self.native != 0 {
            self.device.read(first, &mut data)?;
        }
        data[skip..skip + buf.len()].copy_from_slice(buf);
        self.device.write(first, &data)
    }
    fn flush(&self) -> Result<()> {
        self.device.flush()
    }
    fn losses(&self) -> u64 {
        self.device.losses()
    }
}

const GPT_TYPES: [(u128, &str); 8] = [
    (0xC12A7328_F81F_11D2_BA4B_00A0C93EC93B, "EFI system"),
    (0xE3C9E316_0B5C_4DB8_817D_F92DF00215AE, "Microsoft reserved"),
    (0xEBD0A0A2_B9E5_4433_87C0_68B6B72699C7, "Windows/basic data"),
    (0xDE94BBA4_06D1_4D40_A16A_BFD50179D6AC, "Windows recovery"),
    (0x0FC63DAF_8483_4772_8E79_3D69D8477DE4, "Linux filesystem"),
    (0x4F68BCE3_E8CD_4DB1_96E7_FBCAF984B709, "Linux root (x86-64)"),
    (0x0657FD6D_A4AB_43C4_84E5_0933C84B4F4F, "Linux swap"),
    (0x2B19E5D2_438F_4091_BCD7_4EAB682C685D, "DerpFS"),
];

/// GUIDs store their first three fields little-endian.
fn guid(b: &[u8]) -> u128 {
    let a = u32::from_le_bytes(b[0..4].try_into().unwrap()) as u128;
    let c = u16::from_le_bytes(b[4..6].try_into().unwrap()) as u128;
    let d = u16::from_le_bytes(b[6..8].try_into().unwrap()) as u128;
    a << 96 | c << 80 | d << 64 | u64::from_be_bytes(b[8..16].try_into().unwrap()) as u128
}

fn le32(b: &[u8], at: usize) -> u64 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as u64
}

fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// `start` and `sectors` are in sectors of the disk itself; `view` has 512-byte sectors.
fn add(
    out: &mut Vec<Volume>,
    view: &Arc<dyn BlockDevice>,
    ratio: u64,
    disk: usize,
    number: usize,
    start: u64,
    sectors: u64,
    kind: &'static str,
    unique: [u8; 16],
    gpt_name: Option<String>,
) {
    let (Some(start), Some(sectors)) = (start.checked_mul(ratio), sectors.checked_mul(ratio)) else { return };
    let total = view.sector_count();
    if start != 0 && sectors != 0 && start < total && sectors <= total - start {
        let seen = seen_now(view);
        out.push(Volume { device: view.clone(), start, sectors, disk, number, kind, unique, gpt_name, seen });
    }
}

fn scan_gpt(
    out: &mut Vec<Volume>,
    device: &Arc<dyn BlockDevice>,
    view: &Arc<dyn BlockDevice>,
    disk: usize,
) -> Result<()> {
    let native = device.sector_size();
    let ratio = (native / 512) as u64;
    let mut sector = alloc::vec![0u8; native];
    device.read(1, &mut sector)?;
    // a primary table with wrong checksums (a torn write, damage): the backup, if it is the valid one
    let (table, count, size) = match gpt::fallback(device.as_ref()) {
        Some((table, count)) => (table, count, 128),
        None if &sector[..8] != b"EFI PART" => return Ok(()),
        None => (le64(&sector, 72), le32(&sector, 80) as usize, le32(&sector, 84) as usize),
    };
    if !(128..=512).contains(&size) || native % size != 0 || count > 1024 {
        return Ok(());
    }
    let per = native / size;
    for i in 0..count {
        if i % per == 0 {
            device.read(table.saturating_add((i / per) as u64), &mut sector)?;
        }
        let e = &sector[(i % per) * size..][..size];
        if e[..16] == [0; 16] {
            continue;
        }
        let kind = GPT_TYPES.iter().find(|t| t.0 == guid(e)).map_or("unknown", |t| t.1);
        let (first, last) = (le64(e, 32), le64(e, 40));
        // entries of one GPT must not overlap: a second view of the same sectors could be written through twice
        let overlaps = out.iter().any(|v| {
            v.disk == disk
                && v.start < last.saturating_add(1).saturating_mul(ratio)
                && first.saturating_mul(ratio) < v.start + v.sectors
        });
        if last >= first && last < u64::MAX && !overlaps {
            let unique: [u8; 16] = e[16..32].try_into().unwrap_or([0; 16]);
            // 36 UTF-16 code units; checked (`files::names`) before it is shown anywhere
            let units = e[56..128].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0);
            let name = char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
            add(out, view, ratio, disk, i + 1, first, last - first + 1, kind, unique, Some(name));
        }
    }
    Ok(())
}

/// A FAT12/16 boot sector at sector 0: a jump, 512 bytes per sector, a root directory, a floppy or disk media byte.
fn is_floppy_layout(s: &[u8]) -> bool {
    let word = |at: usize| u16::from_le_bytes([s[at], s[at + 1]]);
    s.len() >= 512
        && (s[0] == 0xEB || s[0] == 0xE9)
        && word(11) == 512
        && s[13].is_power_of_two()
        && s[16] > 0
        && s[16] <= 2
        && word(14) > 0
        && word(17) != 0
        && word(22) != 0
        && s[21] >= 0xF0
}

pub fn scan() -> Vec<Volume> {
    let mut out = Vec::new();
    for (disk, device) in block::devices().iter().enumerate() {
        if !device.present() || device.sector_count() == 0 {
            continue; // pulled out, or a drive without a medium
        }
        // a volume of a removable drive stops working when its medium is changed
        let device = &block::guard(device.clone());
        let native = device.sector_size();
        if native < 512 || native > 4096 || !native.is_power_of_two() {
            continue;
        }
        let ratio = (native / 512) as u64;
        let view: Arc<dyn BlockDevice> = if native == 512 {
            device.clone()
        } else {
            Arc::new(Emulated { device: device.clone(), native, writing: Mutex::new(()) })
        };
        let mut sector = alloc::vec![0u8; native];
        if device.read(0, &mut sector).is_err() {
            continue;
        }
        // an optical disc or its image: no partition table, the ISO 9660 descriptor at logical sector 16
        let mut descriptor = [0u8; 512];
        if view.sector_count() > 68 && view.read(64, &mut descriptor).is_ok() && crate::iso9660::is_iso(&descriptor) {
            out.push(Volume {
                device: view.clone(),
                start: 0,
                sectors: view.sector_count(),
                disk,
                number: 1,
                kind: "ISO 9660",
                unique: [0; 16],
                gpt_name: None,
                seen: seen_now(&view),
            });
            continue;
        }
        if is_floppy_layout(&sector) {
            // a disk without a partition table: a floppy image or an old DOS disk, one FAT12/16 volume
            let total = view.sector_count();
            out.push(Volume {
                device: view.clone(),
                start: 0,
                sectors: total,
                disk,
                number: 1,
                kind: "FAT12/16",
                unique: [0; 16],
                gpt_name: None,
                seen: seen_now(&view),
            });
            continue;
        }
        if sector[510..512] != [0x55, 0xAA] {
            continue;
        }
        let mbr = &sector[..512];
        let entries: Vec<&[u8]> = mbr[446..510].chunks(16).collect();
        if entries.iter().any(|e| e[4] == 0xEE) {
            let _ = scan_gpt(&mut out, device, &view, disk);
            continue;
        }
        for (i, e) in entries.iter().enumerate() {
            let kind = match e[4] {
                0x01 | 0x04 | 0x06 | 0x0E => "FAT16",
                0x0B | 0x0C => "FAT32",
                0x07 => "NTFS/exFAT",
                0x82 => "Linux swap",
                0x83 => "Linux filesystem",
                _ => "unknown",
            };
            if e[4] != 0 && (e[0] == 0 || e[0] == 0x80) {
                let mut unique = [0u8; 16];
                unique[..4].copy_from_slice(&mbr[440..444]);
                add(&mut out, &view, ratio, disk, i + 1, le32(e, 8), le32(e, 12), kind, unique, None);
            }
        }
    }
    out
}
