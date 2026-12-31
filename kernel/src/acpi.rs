//! ACPI: RSDP from the UEFI configuration table, XSDT or RSDT, MADT, FADT and
//! the S5 sleep type from the AML. Everything needed later is copied at boot, so
//! nothing refers to firmware memory afterwards. Damaged tables are skipped.

use crate::efi::{self, MemoryDescriptor};
use crate::phys;
use crate::power::cst;
use crate::sync::Lock;
use crate::{cpu, print, println};
use alloc::boxed::Box;
use alloc::vec::Vec;

const HEADER: usize = 36;
const MAX_TABLE: usize = 4 << 20;
const MAX_TABLES: usize = 128;

const SCI_EN: u16 = 1;
const SLP_TYP: u16 = 7 << 10;
const SLP_EN: u16 = 1 << 13;

/// A hardware register from the FADT.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Register {
    Io(u16),
    Memory(u64),
}

#[derive(Clone, Copy)]
pub struct Table {
    pub signature: [u8; 4],
    pub address: u64,
    pub length: usize,
}

#[derive(Clone, Copy)]
pub struct IoApic {
    pub id: u8,
    pub address: u32,
    pub gsi_base: u32,
}

/// An ISA interrupt that does not arrive at the GSI of the same number.
#[derive(Clone, Copy)]
pub struct Override {
    pub source: u8,
    pub gsi: u32,
    /// MPS INTI flags: polarity in bits 0-1, trigger mode in bits 2-3.
    pub flags: u16,
}

#[derive(Default)]
pub struct Acpi {
    pub revision: u8,
    /// CMOS register of the century, from the FADT (0: none).
    pub century: u8,
    pub xsdt: bool,
    pub tables: Vec<Table>,
    /// Referenced tables that were unreadable, too long or had a bad checksum.
    pub rejected: usize,

    // MADT
    pub local_apic: u64,
    /// APIC ids of the enabled processors.
    pub cpus: Vec<u32>,
    pub io_apics: Vec<IoApic>,
    pub overrides: Vec<Override>,

    // FADT and AML
    pub pm1a: Option<Register>,
    pub pm1b: Option<Register>,
    /// SMI command port and the value that switches the chipset to ACPI mode.
    pub enable: Option<(u16, u8)>,
    pub reset: Option<(Register, u8)>,
    pub hardware_reduced: bool,
    pub sleep_control: Option<Register>,
    /// SLP_TYPa and SLP_TYPb of the soft-off state.
    pub s5: Option<(u8, u8)>,
    /// The processor's C-states as the first `_CST` in the AML has them.
    pub cst: Option<([Option<cst::Cst>; cst::MAX_STATES], usize)>,
}

static ACPI: Lock<Option<&'static Acpi>> = Lock::new(None);

/// The parsed tables, if the firmware had usable ones.
pub fn info() -> Option<&'static Acpi> {
    *ACPI.lock()
}

/// The ACPI 2.0 and 1.0 RSDP addresses (0 = absent). Must be called before
/// ExitBootServices; needs neither heap nor console.
pub fn find_rsdp(system: &efi::SystemTable) -> [u64; 2] {
    let mut found = [0; 2];
    if system.configuration_table.is_null() {
        return found;
    }
    for i in 0..system.table_entries {
        let entry = unsafe { &*system.configuration_table.add(i) };
        if entry.guid == efi::ACPI_20_GUID {
            found[0] = entry.table as u64;
        } else if entry.guid == efi::ACPI_10_GUID {
            found[1] = entry.table as u64;
        }
    }
    found
}

/// Whether paging.rs maps the whole range: everything below 4 GiB except page 0,
/// above that only what the memory map lists.
fn mapped(map: &[u8], descriptor_size: usize, address: u64, length: u64) -> bool {
    let Some(end) = address.checked_add(length) else { return false };
    if address < 0x1000 || end > phys::SPAN {
        return false;
    }
    let mut at = address.max(4 << 30);
    while at < end {
        let next = map.chunks_exact(descriptor_size).find_map(|chunk| {
            let d = unsafe { (chunk.as_ptr() as *const MemoryDescriptor).read_unaligned() };
            let stop = d.physical_start.saturating_add(d.pages.saturating_mul(4096));
            (d.physical_start <= at && at < stop).then_some(stop)
        });
        match next {
            Some(stop) => at = stop,
            None => return false,
        }
    }
    true
}

/// Parses the tables. Call after paging::init and before the boot services
/// memory is reclaimed. `map` is the UEFI memory map.
pub fn init(rsdp: [u64; 2], map: &[u8], descriptor_size: usize) {
    let read = |address: u64, length: usize| -> Option<Vec<u8>> {
        if !mapped(map, descriptor_size, address, length as u64) {
            return None;
        }
        let mut copy = Vec::new();
        copy.try_reserve_exact(length).ok()?;
        for i in 0..length {
            copy.push(unsafe { phys::ptr::<u8>(address + i as u64).read_volatile() });
        }
        Some(copy)
    };
    let usable = |r: Register| match r {
        Register::Io(_) => true,
        Register::Memory(a) => mapped(map, descriptor_size, a, 8),
    };
    let parsed = rsdp.iter().find_map(|&address| parse(&read, address));
    if let Some(mut acpi) = parsed {
        acpi.pm1a = acpi.pm1a.filter(|&r| usable(r));
        acpi.pm1b = acpi.pm1b.filter(|&r| usable(r));
        acpi.sleep_control = acpi.sleep_control.filter(|&r| usable(r));
        acpi.reset = acpi.reset.filter(|&(r, _)| usable(r));
        *ACPI.lock() = Some(Box::leak(Box::new(acpi)));
    }
}

fn u8_at(data: &[u8], at: usize) -> Option<u8> {
    data.get(at).copied()
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn u64_at(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(data.get(at..at.checked_add(8)?)?.try_into().ok()?))
}

fn checksum_ok(data: &[u8]) -> bool {
    data.iter().fold(0u8, |sum, &b| sum.wrapping_add(b)) == 0
}

type Read<'a> = dyn Fn(u64, usize) -> Option<Vec<u8>> + 'a;

/// A whole system description table with a plausible length and good checksum.
fn read_table(read: &Read, address: u64) -> Option<Vec<u8>> {
    let header = read(address, HEADER)?;
    let length = u32_at(&header, 4)? as usize;
    if !(HEADER..=MAX_TABLE).contains(&length) {
        return None;
    }
    let table = read(address, length)?;
    checksum_ok(&table).then_some(table)
}

/// The table addresses listed by the XSDT (8-byte entries) or RSDT (4-byte).
fn root_entries(read: &Read, address: u64, signature: &[u8; 4], size: usize) -> Option<Vec<u64>> {
    let table = read_table(read, address)?;
    if &table[..4] != signature {
        return None;
    }
    let entries = table[HEADER..].chunks_exact(size).take(MAX_TABLES);
    Some(entries.map(|e| e.iter().rev().fold(0, |a, &b| a << 8 | b as u64)).collect())
}

fn parse(read: &Read, rsdp: u64) -> Option<Acpi> {
    let first = read(rsdp, 20)?;
    if &first[..8] != b"RSD PTR " || !checksum_ok(&first) {
        return None;
    }
    let mut acpi = Acpi { revision: first[15], ..Acpi::default() };

    let mut entries = None;
    if acpi.revision >= 2 {
        let length = read(rsdp, 36).and_then(|r| u32_at(&r, 20)).map_or(0, |l| l as usize);
        if (36..=4096).contains(&length)
            && let Some(full) = read(rsdp, length).filter(|r| checksum_ok(r))
        {
            let xsdt = u64_at(&full, 24)?;
            entries = root_entries(read, xsdt, b"XSDT", 8);
            acpi.xsdt = entries.is_some();
        }
    }
    let entries = entries.or_else(|| root_entries(read, u32_at(&first, 16)? as u64, b"RSDT", 4))?;

    let (mut fadt, mut madt, mut ssdts) = (None, None, Vec::new());
    for address in entries {
        if address == 0 {
            continue;
        }
        let Some(table) = add(read, &mut acpi, address) else { continue };
        match &table[..4] {
            b"FACP" if fadt.is_none() => fadt = Some(table),
            b"APIC" if madt.is_none() => madt = Some(table),
            b"SSDT" => {
                acpi.cst = acpi.cst.or_else(|| cst::find(&table[HEADER..]));
                ssdts.push(address);
            }
            _ => {}
        }
    }
    if let Some(madt) = madt {
        parse_madt(&mut acpi, &madt);
    }
    if let Some(fadt) = fadt {
        parse_fadt(&mut acpi, &fadt);
        // The DSDT is only referenced by the FADT; prefer the 64-bit pointer.
        let pointers = [u64_at(&fadt, 140), u32_at(&fadt, 40).map(u64::from)];
        for address in pointers.into_iter().flatten().filter(|&a| a != 0) {
            if let Some(dsdt) = add(read, &mut acpi, address) {
                acpi.s5 = find_s5(&dsdt);
                acpi.cst = cst::find(&dsdt[HEADER..]).or(acpi.cst);
                break;
            }
        }
        // One at a time: they are only needed if the DSDT has no \_S5.
        for address in ssdts {
            if acpi.s5.is_some() {
                break;
            }
            acpi.s5 = read_table(read, address).and_then(|t| find_s5(&t));
        }
    }
    Some(acpi)
}

/// Reads, validates and records one table.
fn add(read: &Read, acpi: &mut Acpi, address: u64) -> Option<Vec<u8>> {
    let Some(table) = read_table(read, address) else {
        acpi.rejected += 1;
        return None;
    };
    let signature = [table[0], table[1], table[2], table[3]];
    acpi.tables.push(Table { signature, address, length: table.len() });
    Some(table)
}

fn parse_madt(acpi: &mut Acpi, madt: &[u8]) {
    let Some(local_apic) = u32_at(madt, 36) else { return };
    acpi.local_apic = local_apic as u64;
    let mut at = 44;
    while let (Some(kind), Some(length)) = (u8_at(madt, at), u8_at(madt, at + 1)) {
        let length = length as usize;
        if length < 2 {
            break;
        }
        let Some(entry) = madt.get(at..at + length) else { break };
        // All offsets below are inside the entry once its length is checked.
        let word = |o| u32_at(entry, o).unwrap_or(0);
        let mut cpu = |id: u32| {
            if !acpi.cpus.contains(&id) {
                acpi.cpus.push(id);
            }
        };
        match kind {
            // processor local APIC; flags bit 0 = enabled
            0 if length >= 8 && word(4) & 1 != 0 => cpu(entry[3] as u32),
            1 if length >= 12 => acpi.io_apics.push(IoApic { id: entry[2], address: word(4), gsi_base: word(8) }),
            2 if length >= 10 => {
                acpi.overrides.push(Override { source: entry[3], gsi: word(4), flags: u16_at(entry, 8).unwrap_or(0) })
            }
            5 if length >= 12 => acpi.local_apic = u64_at(entry, 4).unwrap_or(acpi.local_apic),
            // processor local x2APIC
            9 if length >= 16 && word(8) & 1 != 0 => cpu(word(4)),
            _ => {}
        }
        at += length;
    }
}

/// A generic address structure; only I/O ports and memory are supported.
fn generic_address(data: &[u8], at: usize) -> Option<Register> {
    let address = u64_at(data, at.checked_add(4)?)?;
    if address == 0 {
        return None;
    }
    match u8_at(data, at)? {
        0 => Some(Register::Memory(address)),
        1 => u16::try_from(address).ok().map(Register::Io),
        _ => None,
    }
}

fn parse_fadt(acpi: &mut Acpi, fadt: &[u8]) {
    let port = |at| u32_at(fadt, at).and_then(|p| u16::try_from(p).ok()).filter(|&p| p != 0);
    let flags = u32_at(fadt, 112).unwrap_or(0);
    acpi.hardware_reduced = flags & 1 << 20 != 0;
    // The 64-bit fields win where they exist.
    acpi.pm1a = generic_address(fadt, 172).or_else(|| port(64).map(Register::Io));
    acpi.pm1b = generic_address(fadt, 184).or_else(|| port(68).map(Register::Io));
    acpi.enable = port(48).zip(u8_at(fadt, 52).filter(|&v| v != 0));
    if flags & 1 << 10 != 0 {
        acpi.reset = generic_address(fadt, 116).zip(u8_at(fadt, 128));
    }
    acpi.sleep_control = generic_address(fadt, 244);
    acpi.century = if fadt.len() > 108 { u8_at(fadt, 108).unwrap_or(0) } else { 0 };
}

/// `Name (\_S5, Package () { SLP_TYPa, SLP_TYPb, .. })` in AML byte code.
fn find_s5(table: &[u8]) -> Option<(u8, u8)> {
    let aml = table.get(HEADER..)?;
    aml.windows(4).enumerate().filter(|(_, w)| w == b"_S5_").find_map(|(at, _)| {
        let before = &aml[..at];
        if !(before.ends_with(&[0x08]) || before.ends_with(&[0x08, b'\\'])) {
            return None;
        }
        s5_package(&aml[at + 4..])
    })
}

fn s5_package(aml: &[u8]) -> Option<(u8, u8)> {
    if u8_at(aml, 0)? != 0x12 {
        return None;
    }
    // PackageOp, PkgLength (1 to 4 bytes), element count, elements
    let mut at = 2 + (u8_at(aml, 1)? >> 6) as usize;
    let count = u8_at(aml, at)?;
    at += 1;
    let mut integer = || -> Option<u32> {
        let (value, size) = match u8_at(aml, at)? {
            0x00 => (0, 1),
            0x01 => (1, 1),
            0xFF => (u32::MAX, 1),
            0x0A => (u8_at(aml, at + 1)? as u32, 2),
            0x0B => (u16_at(aml, at + 1)? as u32, 3),
            0x0C => (u32_at(aml, at + 1)?, 5),
            _ => return None,
        };
        at += size;
        Some(value)
    };
    if count == 0 {
        return None;
    }
    let a = integer()?;
    // A single element holds both values in its two low bytes.
    let b = if count == 1 { a >> 8 } else { integer()? };
    Some((a as u8 & 7, b as u8 & 7))
}

fn read16(register: Register) -> u16 {
    match register {
        Register::Io(port) => cpu::inw(port),
        Register::Memory(address) => unsafe { phys::ptr::<u16>(address).read_volatile() },
    }
}

fn write16(register: Register, value: u16) {
    match register {
        Register::Io(port) => cpu::outw(port, value),
        Register::Memory(address) => unsafe { phys::ptr::<u16>(address).write_volatile(value) },
    }
}

fn write8(register: Register, value: u8) {
    match register {
        Register::Io(port) => cpu::outb(port, value),
        Register::Memory(address) => unsafe { phys::ptr::<u8>(address).write_volatile(value) },
    }
}

fn wait_ms(ms: u64, mut done: impl FnMut() -> bool) {
    let deadline = cpu::Deadline::after_ms(ms);
    while !done() && !deadline.expired() {
        core::hint::spin_loop();
    }
}

/// Enters the soft-off state. Returns only on failure, with the reason.
pub fn power_off() -> &'static str {
    let Some(acpi) = info() else { return "no ACPI tables" };
    let Some((typa, typb)) = acpi.s5 else { return "no \\_S5 sleep type found" };
    if acpi.hardware_reduced {
        let Some(control) = acpi.sleep_control else { return "no sleep control register" };
        write8(control, typa << 2 | 1 << 5);
    } else {
        let Some(pm1a) = acpi.pm1a else { return "no PM1a control register" };
        if read16(pm1a) & SCI_EN == 0
            && let Some((port, value)) = acpi.enable
        {
            cpu::outb(port, value);
            wait_ms(1000, || read16(pm1a) & SCI_EN != 0);
        }
        let blocks = [(Some(pm1a), typa), (acpi.pm1b, typb)];
        // First the sleep type, then the same with the enable bit.
        for enable in [0, SLP_EN] {
            for (register, kind) in blocks {
                if let Some(register) = register {
                    let keep = read16(register) & !(SLP_TYP | SLP_EN);
                    write16(register, keep | (kind as u16) << 10 | enable);
                }
            }
        }
    }
    wait_ms(2000, || false);
    "the machine did not power off"
}

/// Resets through the FADT reset register. Returns only on failure.
pub fn reset() -> &'static str {
    let Some(acpi) = info() else { return "no ACPI tables" };
    let Some((register, value)) = acpi.reset else { return "no usable ACPI reset register" };
    write8(register, value);
    wait_ms(2000, || false);
    "the machine did not reset"
}

fn print_signature(signature: [u8; 4]) {
    for b in signature {
        print!("{}", if b.is_ascii_graphic() { b as char } else { '?' });
    }
}

/// The shell command `acpi`.
pub fn print_info() {
    let Some(acpi) = info() else {
        println!("ACPI: no usable tables");
        return;
    };
    println!(
        "ACPI revision {} via {}, {} tables, {} rejected",
        acpi.revision,
        if acpi.xsdt { "XSDT" } else { "RSDT" },
        acpi.tables.len(),
        acpi.rejected
    );
    for table in &acpi.tables {
        print!("  ");
        print_signature(table.signature);
        println!("  at {:08x}, {} bytes", table.address, table.length);
    }
    println!("CPUs: {}, local APIC at {:08x}", acpi.cpus.len(), acpi.local_apic);
    if !acpi.cpus.is_empty() {
        print!("  APIC ids:");
        for id in &acpi.cpus {
            print!(" {id}");
        }
        println!("");
    }
    for io in &acpi.io_apics {
        println!("IOAPIC {} at {:08x}, GSI base {}", io.id, io.address, io.gsi_base);
    }
    for o in &acpi.overrides {
        println!("  override: IRQ {} -> GSI {}, flags {:x}", o.source, o.gsi, o.flags);
    }
    println!(
        "PM1a {:x?}, PM1b {:x?}{}",
        acpi.pm1a,
        acpi.pm1b,
        if acpi.hardware_reduced { ", hardware-reduced" } else { "" }
    );
    match acpi.s5 {
        Some((a, b)) => println!("S5 sleep type: {a}, {b}"),
        None => println!("S5 sleep type: not found"),
    }
    match acpi.reset {
        Some((register, value)) => println!("Reset register {register:x?}, value {value:x}"),
        None => println!("Reset register: none"),
    }
}
