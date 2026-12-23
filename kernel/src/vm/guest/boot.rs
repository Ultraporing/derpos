//! The Linux x86 boot protocol, 64-bit entry (Documentation/arch/x86/boot.rst). The kernel file, the initial RAM disk
//! and the command line are untrusted: every number from the header is checked against the files and the guest memory.
//! Uses nothing of the kernel, so `derptool` tests it on the host.

/// Guest addresses of what the host puts below 1 MiB.
const GDT: usize = 0x500;
const STACK: u64 = 0x7000;
const ZERO_PAGE: usize = 0x7000;
const TABLES: usize = 0x9000; // PML4, PDPT, four page directories
const CMDLINE: usize = 0x20000;
const CMDLINE_ROOM: usize = 2048;
/// Conventional memory ends here; the BIOS area above it is reserved.
const LOW_END: u64 = 0x9FC00;
const HIGH: u64 = 0x10_0000;

use super::screen::Screen;

/// How the guest starts.
#[derive(Debug)]
pub struct Entry {
    pub rip: u64,
    pub rsi: u64,
    pub rsp: u64,
    pub cr3: u64,
    pub gdt: u64,
}

fn u16_at(data: &[u8], at: usize) -> u16 {
    data.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from(u16_at(data, at)) | u32::from(u16_at(data, at + 2)) << 16
}

fn u64_at(data: &[u8], at: usize) -> u64 {
    u64::from(u32_at(data, at)) | u64::from(u32_at(data, at + 4)) << 32
}

fn put32(ram: &mut [u8], at: usize, value: u32) {
    ram[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put64(ram: &mut [u8], at: usize, value: u64) {
    ram[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

/// Puts kernel, initial RAM disk, command line, boot parameters, GDT and identity page tables into `ram`, which
/// starts at guest address 0 and is zeroed.
pub fn load(
    ram: &mut [u8],
    kernel: &[u8],
    initrd: &[u8],
    cmdline: &str,
    screen: Option<Screen>,
) -> Result<Entry, &'static str> {
    let size = ram.len() as u64;
    if size < 32 << 20 || size > 3 << 30 {
        return Err("unsupported guest memory size");
    }
    if kernel.len() < 0x268 || u16_at(kernel, 0x1FE) != 0xAA55 || kernel[0x202..0x206] != *b"HdrS" {
        return Err("not a Linux kernel image (bzImage)");
    }
    if u16_at(kernel, 0x206) < 0x020C || u16_at(kernel, 0x236) & 1 == 0 {
        return Err("the kernel has no 64-bit boot entry (x86-64 kernel of 3.8 or newer needed)");
    }
    let sectors = if kernel[0x1F1] == 0 { 4 } else { kernel[0x1F1] as usize };
    let payload = kernel.get((sectors + 1) * 512..).filter(|p| p.len() > 0x200).ok_or("the kernel image is cut off")?;
    let load = u64_at(kernel, 0x258);
    let init = u64::from(u32_at(kernel, 0x260)).max(payload.len() as u64);
    let end = load.checked_add(init).ok_or("bad kernel load address")?;
    if load < HIGH || load % 4096 != 0 || end > size {
        return Err("the kernel does not fit into the guest memory");
    }
    let limit = (u32_at(kernel, 0x238) as usize).min(CMDLINE_ROOM - 1);
    if cmdline.len() > limit || cmdline.contains('\0') {
        return Err("the kernel command line is too long");
    }
    // the frame buffer takes the top of the memory, the RAM disk goes below it as far as the header allows
    let picture = match screen {
        Some(s) => {
            s.base(size as usize).map(|at| at as u64).filter(|&at| at >= end).ok_or("the screen does not fit")?
        }
        None => size,
    };
    let top = picture.min(u64::from(u32_at(kernel, 0x22C)) + 1);
    let disk = top.checked_sub(initrd.len() as u64).map(|at| at & !0xFFF).filter(|&at| at >= end);
    let disk = match (initrd.is_empty(), disk) {
        (true, _) => 0,
        (false, Some(at)) => at,
        (false, None) => return Err("the initial RAM disk does not fit into the guest memory"),
    };

    ram[load as usize..load as usize + payload.len()].copy_from_slice(payload);
    ram[disk as usize..disk as usize + initrd.len()].copy_from_slice(initrd);
    ram[CMDLINE..CMDLINE + cmdline.len()].copy_from_slice(cmdline.as_bytes());

    // the setup header as the file has it, then what the boot loader fills in
    let header = (0x202 + kernel[0x201] as usize).min(0x290).min(kernel.len());
    ram[ZERO_PAGE + 0x1F1..ZERO_PAGE + header].copy_from_slice(&kernel[0x1F1..header]);
    ram[ZERO_PAGE + 0x210] = 0xFF; // boot loader without an assigned number
    put32(ram, ZERO_PAGE + 0x218, disk as u32);
    put32(ram, ZERO_PAGE + 0x21C, initrd.len() as u32);
    put32(ram, ZERO_PAGE + 0x228, CMDLINE as u32);
    if let Some(s) = screen {
        s.describe(&mut ram[ZERO_PAGE..ZERO_PAGE + 0x1000], picture as u32);
    }
    // the memory map: usable below the BIOS area and from 1 MiB, the frame buffer reserved
    let low = [(0, LOW_END, 1u32), (LOW_END, HIGH - LOW_END, 2), (HIGH, picture - HIGH, 1)];
    let map = low.into_iter().chain(screen.map(|_| (picture, size - picture, 2)));
    ram[ZERO_PAGE + 0x1E8] = 3 + u8::from(screen.is_some());
    for (i, (start, length, kind)) in map.enumerate() {
        let at = ZERO_PAGE + 0x2D0 + i * 20;
        put64(ram, at, start);
        put64(ram, at + 8, length);
        put32(ram, at + 16, kind);
    }

    put64(ram, GDT + 0x10, 0x00AF_9B00_0000_FFFF); // __BOOT_CS: 64-bit code
    put64(ram, GDT + 0x18, 0x00CF_9300_0000_FFFF); // __BOOT_DS
    // the first 4 GiB mapped to themselves with 2 MiB pages
    put64(ram, TABLES, (TABLES + 0x1000) as u64 | 3);
    for directory in 0..4 {
        let table = TABLES + 0x2000 + directory * 0x1000;
        put64(ram, TABLES + 0x1000 + directory * 8, table as u64 | 3);
        for i in 0..512 {
            put64(ram, table + i * 8, ((directory * 512 + i) as u64) << 21 | 0x83);
        }
    }
    Ok(Entry { rip: load + 0x200, rsi: ZERO_PAGE as u64, rsp: STACK, cr3: TABLES as u64, gdt: GDT as u64 })
}
