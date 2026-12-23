//! The ACPI tables of the guest: one processor with its APIC, the I/O APIC, the power management ports and a PCI bus
//! with the routing of its interrupts. Uses nothing of the kernel, so `derptool` tests it.

use alloc::vec::Vec;

/// Where the tables lie: in the BIOS area, which the memory map reserves; an operating system finds them by itself.
pub const BASE: usize = 0xE0000;
const END: usize = 0x10_0000;
/// Power management ports: PM1 event block, PM1 control block, PM timer.
pub const PM1_EVENT: u16 = 0x600;
pub const PM1_CONTROL: u16 = 0x604;
pub const PM_TIMER: u16 = 0x608;
pub const PM_TIMER_HZ: u64 = 3_579_545;
/// The interrupt of power management events (none ever happens).
const SCI: u8 = 7;

fn table(signature: &[u8; 4], revision: u8, body: &[u8]) -> Vec<u8> {
    let mut t = Vec::with_capacity(36 + body.len());
    t.extend_from_slice(signature);
    t.extend_from_slice(&(36 + body.len() as u32).to_le_bytes());
    t.extend_from_slice(&[revision, 0]);
    t.extend_from_slice(b"DERPOSDERPVM  \x01\0\0\0DERP\x01\0\0\0");
    t.extend_from_slice(body);
    t[9] = checksum(&t);
    t
}

fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |sum, &b| sum.wrapping_sub(b))
}

/// An AML object with a package length: `opcode`, the length (which counts itself) and `body`.
fn package(opcode: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = opcode.to_vec();
    if body.len() + 1 < 64 {
        out.push(body.len() as u8 + 1);
    } else {
        let length = body.len() + 2;
        out.extend_from_slice(&[0x40 | (length & 0xF) as u8, (length >> 4) as u8]);
    }
    out.extend_from_slice(body);
    out
}

fn name(name: &[u8; 4], value: &[u8]) -> Vec<u8> {
    [&[0x08u8][..], name, value].concat()
}

fn dword(value: u32) -> Vec<u8> {
    [&[0x0Cu8][..], &value.to_le_bytes()].concat()
}

/// An address space descriptor of 2 or 4 bytes per field: kind, flags, first, last, length.
fn window(tag: u8, kind: u8, flags: u8, first: u32, last: u32, wide: usize) -> Vec<u8> {
    let mut d = [&[tag][..], &(3 + 5 * wide as u16).to_le_bytes(), &[kind, 0x0C, flags]].concat();
    for value in [0, first, last, 0, last - first + 1] {
        d.extend_from_slice(&value.to_le_bytes()[..wide]);
    }
    d
}

/// The differentiated system description: the PCI bus with the interrupt of each device, and how to switch off.
fn dsdt(interrupts: &[(u8, u8)]) -> Vec<u8> {
    let mut resources = window(0x88, 2, 0, 0, 0xFF, 2);
    resources.extend_from_slice(&[0x47, 1, 0xF8, 0x0C, 0xF8, 0x0C, 1, 8]); // the configuration ports
    resources.extend(window(0x88, 1, 3, 0, 0x0CF7, 2));
    resources.extend(window(0x88, 1, 3, 0x0D00, 0xFFFF, 2));
    resources.extend(window(0x87, 0, 1, 0xC000_0000, 0xFEBF_FFFF, 4));
    resources.extend_from_slice(&[0x79, 0]);
    let buffer = [&[0x0Bu8][..], &(resources.len() as u16).to_le_bytes(), &resources].concat();

    let mut routes = Vec::new();
    for &(device, line) in interrupts {
        // device and any function, pin A, no link device, the global interrupt
        let entry = [&[4u8][..], &dword(u32::from(device) << 16 | 0xFFFF), &[0, 0], &[0x0A, line]].concat();
        routes.extend(package(&[0x12], &entry));
    }
    let routes = package(&[0x12], &[&[interrupts.len() as u8][..], &routes].concat());

    let mut bus = b"PCI0".to_vec();
    bus.extend(name(b"_HID", &dword(0x030A_D041))); // PNP0A03
    bus.extend(name(b"_UID", &[0]));
    bus.extend(name(b"_ADR", &[0]));
    bus.extend(name(b"_CRS", &package(&[0x11], &buffer)));
    bus.extend(name(b"_PRT", &routes));
    let mut body = package(&[0x10], &[&b"\\_SB_"[..], &package(&[0x5B, 0x82], &bus)].concat());
    // \_S5: the sleep type that means "off"
    body.extend([&[0x08u8][..], b"\\_S5_", &package(&[0x12], &[4, 0x0A, 5, 0x0A, 5, 0, 0])].concat());
    table(b"DSDT", 2, &body)
}

fn madt() -> Vec<u8> {
    let mut body = [&0xFEE0_0000u32.to_le_bytes()[..], &1u32.to_le_bytes()].concat(); // there are 8259A too
    body.extend_from_slice(&[0, 8, 0, 0, 1, 0, 0, 0]); // the processor, enabled
    body.extend_from_slice(&[1, 12, 1, 0]); // the I/O APIC
    body.extend_from_slice(&0xFEC0_0000u32.to_le_bytes());
    body.extend_from_slice(&0u32.to_le_bytes());
    body.extend_from_slice(&[2, 10, 0, 0, 2, 0, 0, 0, 0, 0]); // the timer is on pin 2
    body.extend_from_slice(&[2, 10, 0, SCI, SCI, 0, 0, 0, 0x0D, 0]); // level, active high
    body.extend_from_slice(&[4, 6, 0xFF, 0, 0, 1]); // NMI on LINT1
    table(b"APIC", 3, &body)
}

fn fadt(facs: u32, dsdt: u32) -> Vec<u8> {
    let mut body = [0u8; 244 - 36];
    let mut put = |at: usize, bytes: &[u8]| body[at - 36..at - 36 + bytes.len()].copy_from_slice(bytes);
    put(36, &facs.to_le_bytes());
    put(40, &dsdt.to_le_bytes());
    put(46, &u16::from(SCI).to_le_bytes());
    put(56, &u32::from(PM1_EVENT).to_le_bytes());
    put(64, &u32::from(PM1_CONTROL).to_le_bytes());
    put(76, &u32::from(PM_TIMER).to_le_bytes());
    put(88, &[4, 2, 0, 4]); // lengths of the blocks
    put(96, &101u16.to_le_bytes()); // no C2, no C3
    put(98, &1001u16.to_le_bytes());
    put(109, &3u16.to_le_bytes()); // legacy devices and a keyboard controller
    put(112, &(1u32 | 1 << 4 | 1 << 5).to_le_bytes()); // WBINVD works; no power and sleep button
    put(140, &u64::from(dsdt).to_le_bytes());
    table(b"FACP", 3, &body)
}

/// Writes the tables into `ram`; `interrupts` names the line of each PCI device (by its device number).
pub fn write(ram: &mut [u8], interrupts: &[(u8, u8)]) -> Result<(), &'static str> {
    let mut at = BASE + 64; // the root pointer comes first
    let mut place = |bytes: &[u8]| -> Result<u32, &'static str> {
        let here = at.next_multiple_of(64);
        let end = here + bytes.len();
        ram.get_mut(here..end).filter(|_| end <= END).ok_or("no room for the ACPI tables")?.copy_from_slice(bytes);
        at = end;
        Ok(here as u32)
    };
    let mut facs = [0u8; 64];
    facs[..4].copy_from_slice(b"FACS");
    facs[4] = 64;
    facs[32] = 2; // version
    let facs = place(&facs)?;
    let dsdt = place(&dsdt(interrupts))?;
    let fadt = place(&fadt(facs, dsdt))?;
    let madt = place(&madt())?;
    let list = [u64::from(fadt).to_le_bytes(), u64::from(madt).to_le_bytes()].concat();
    let xsdt = place(&table(b"XSDT", 1, &list))?;

    let mut root = [0u8; 36];
    root[..8].copy_from_slice(b"RSD PTR ");
    root[9..15].copy_from_slice(b"DERPOS");
    root[15] = 2;
    root[20] = 36;
    root[24..32].copy_from_slice(&u64::from(xsdt).to_le_bytes());
    root[8] = checksum(&root[..20]);
    root[32] = checksum(&root);
    ram.get_mut(BASE..BASE + 36).ok_or("no room for the ACPI tables")?.copy_from_slice(&root);
    Ok(())
}
