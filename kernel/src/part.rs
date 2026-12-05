//! GPT and MBR partition tables.

use crate::block::{self, BlockDevice, Result};
use crate::println;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// A partition. All sector numbers are relative to its start.
#[derive(Clone)]
pub struct Volume {
    device: Arc<dyn BlockDevice>,
    start: u64,
    pub sectors: u64,
    pub disk: usize,
    pub number: usize,
    pub kind: &'static str,
}

impl Volume {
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
    pub fn write(&self, lba: u64, buf: &[u8]) -> Result<()> {
        self.check(lba, buf.len())?;
        self.device.write(self.start + lba, buf)
    }
    pub fn flush(&self) -> Result<()> {
        self.device.flush()
    }
}

const GPT_TYPES: [(u128, &str); 7] = [
    (0xC12A7328_F81F_11D2_BA4B_00A0C93EC93B, "EFI system"),
    (0xE3C9E316_0B5C_4DB8_817D_F92DF00215AE, "Microsoft reserved"),
    (0xEBD0A0A2_B9E5_4433_87C0_68B6B72699C7, "Windows/basic data"),
    (0xDE94BBA4_06D1_4D40_A16A_BFD50179D6AC, "Windows recovery"),
    (0x0FC63DAF_8483_4772_8E79_3D69D8477DE4, "Linux filesystem"),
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

fn add(out: &mut Vec<Volume>, device: &Arc<dyn BlockDevice>, disk: usize, number: usize, start: u64, sectors: u64, kind: &'static str) {
    let total = device.sector_count();
    if start != 0 && sectors != 0 && start < total && sectors <= total - start {
        out.push(Volume { device: device.clone(), start, sectors, disk, number, kind });
    }
}

fn scan_gpt(out: &mut Vec<Volume>, device: &Arc<dyn BlockDevice>, disk: usize) -> Result<()> {
    let mut sector = [0u8; 512];
    device.read(1, &mut sector)?;
    if &sector[..8] != b"EFI PART" {
        return Ok(());
    }
    let (table, count, size) = (le64(&sector, 72), le32(&sector, 80) as usize, le32(&sector, 84) as usize);
    if !(128..=512).contains(&size) || 512 % size != 0 || count > 1024 {
        return Ok(());
    }
    let per = 512 / size;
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
        if last >= first && last < u64::MAX {
            add(out, device, disk, i + 1, first, last - first + 1, kind);
        }
    }
    Ok(())
}

pub fn scan() -> Vec<Volume> {
    let mut out = Vec::new();
    for (disk, device) in block::devices().iter().enumerate() {
        let mut mbr = [0u8; 512];
        if device.sector_size() != 512 || device.read(0, &mut mbr).is_err() || mbr[510..] != [0x55, 0xAA] {
            continue;
        }
        let entries: Vec<&[u8]> = mbr[446..510].chunks(16).collect();
        if entries.iter().any(|e| e[4] == 0xEE) {
            let _ = scan_gpt(&mut out, device, disk);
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
                add(&mut out, device, disk, i + 1, le32(e, 8), le32(e, 12), kind);
            }
        }
    }
    out
}

pub fn list(volumes: &[Volume]) {
    let devices = block::devices();
    if devices.is_empty() {
        println!("no disks found (only SATA/AHCI is supported so far)");
    }
    for (n, d) in devices.iter().enumerate() {
        println!("d{n}  {} MiB", d.sector_count() * d.sector_size() as u64 >> 20);
        for v in volumes.iter().filter(|v| v.disk == n) {
            println!("  d{n}p{}  {} MiB  {}", v.number, v.sectors / 2048, v.kind);
        }
    }
}
