//! The ACPI tables of the guest: its processors with their APICs, the I/O APIC, the power management ports and a PCI bus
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
/// Where the addresses of PCI devices begin without firmware.
const DEVICES: u32 = 0xC000_0000;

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

/// A device with a hardware identifier, I/O port descriptors and one interrupt line.
fn ps2(id: &[u8; 4], hid: u32, ports: &[u8], line: u8) -> Vec<u8> {
    let mut resources = ports.to_vec();
    resources.push(0x22); // IRQ without flags
    resources.extend_from_slice(&(1u16 << line).to_le_bytes());
    resources.extend_from_slice(&[0x79, 0]);
    let buffer = [&[0x0A, resources.len() as u8][..], &resources].concat();
    let mut body = id.to_vec();
    body.extend(name(b"_HID", &dword(hid)));
    body.extend(name(b"_CRS", &package(&[0x11], &buffer)));
    package(&[0x5B, 0x82], &body)
}

/// The differentiated system description: the PCI bus with the interrupt of each device, the keyboard controller's
/// keyboard and mouse, and how to switch off.
fn dsdt(interrupts: &[(u8, u8)], devices: u32, cpus: u8) -> Vec<u8> {
    let mut resources = window(0x88, 2, 0, 0, 0xFF, 2);
    resources.extend_from_slice(&[0x47, 1, 0xF8, 0x0C, 0xF8, 0x0C, 1, 8]); // the configuration ports
    resources.extend(window(0x88, 1, 3, 0, 0x0CF7, 2));
    resources.extend(window(0x88, 1, 3, 0x0D00, 0xFFFF, 2));
    resources.extend(window(0x87, 0, 1, devices, 0xFEBF_FFFF, 4));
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
    let mut devices = package(&[0x5B, 0x82], &bus);
    // the keyboard controller's two devices: without them ACPI systems such as Windows look for none
    let ports = [0x47, 1, 0x60, 0, 0x60, 0, 1, 1, 0x47, 1, 0x64, 0, 0x64, 0, 1, 1];
    devices.extend(ps2(b"KBD_", 0x0303_D041, &ports, 1)); // PNP0303
    devices.extend(ps2(b"MOU_", 0x130F_D041, &[], 12)); // PNP0F13
    // the processors, under the numbers the MADT gives them
    for cpu in 0..cpus {
        let mut body = [b'C', b'0', b'0', b'0' + cpu].to_vec();
        body.extend(name(b"_HID", b"\x0DACPI0007\0"));
        body.extend(name(b"_UID", &[0x0A, cpu]));
        devices.extend(package(&[0x5B, 0x82], &body));
    }
    let mut body = package(&[0x10], &[&b"\\_SB_"[..], &devices].concat());
    // \_S5: the sleep type that means "off"
    body.extend([&[0x08u8][..], b"\\_S5_", &package(&[0x12], &[4, 0x0A, 5, 0x0A, 5, 0, 0])].concat());
    table(b"DSDT", 2, &body)
}

fn madt(cpus: u8) -> Vec<u8> {
    let mut body = [&0xFEE0_0000u32.to_le_bytes()[..], &1u32.to_le_bytes()].concat(); // there are 8259A too
    for cpu in 0..cpus {
        body.extend_from_slice(&[0, 8, cpu, cpu, 1, 0, 0, 0]); // a processor and its APIC, enabled
    }
    body.extend_from_slice(&[1, 12, cpus, 0]); // the I/O APIC, with an ID above the processors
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

/// The tables in one piece, to be placed at `base`, and where each of them and each pointer in them lies.
struct Set {
    bytes: Vec<u8>,
    root: [u8; 36],
    /// Offset and length of the tables with a checksum.
    tables: Vec<(u32, u32)>,
    /// Offset and width of the fields that hold an address (`base` plus an offset).
    pointers: Vec<(u32, u8)>,
}

fn set(base: u32, interrupts: &[(u8, u8)], devices: u32, cpus: u8) -> Set {
    // at least the boot processor, at most one digit of a name
    let cpus = cpus.clamp(1, 8);
    let mut bytes = Vec::new();
    let mut tables = Vec::new();
    let mut place = |table: &[u8], checked: bool| -> u32 {
        bytes.resize(bytes.len().next_multiple_of(64), 0);
        let here = bytes.len() as u32;
        bytes.extend_from_slice(table);
        if checked {
            tables.push((here, table.len() as u32));
        }
        base + here
    };
    let mut facs = [0u8; 64];
    facs[..4].copy_from_slice(b"FACS");
    facs[4] = 64;
    facs[32] = 2; // version
    let facs = place(&facs, false);
    let dsdt = place(&dsdt(interrupts, devices, cpus), true);
    let fadt = place(&fadt(facs, dsdt), true);
    let madt = place(&madt(cpus), true);
    let list = [u64::from(fadt).to_le_bytes(), u64::from(madt).to_le_bytes()].concat();
    let xsdt = place(&table(b"XSDT", 1, &list), true);

    let mut root = [0u8; 36];
    root[..8].copy_from_slice(b"RSD PTR ");
    root[9..15].copy_from_slice(b"DERPOS");
    root[15] = 2;
    root[20] = 36;
    root[24..32].copy_from_slice(&u64::from(xsdt).to_le_bytes());
    root[8] = checksum(&root[..20]);
    root[32] = checksum(&root);
    let (fadt, xsdt) = (fadt - base, xsdt - base);
    let pointers = [(fadt + 36, 4), (fadt + 40, 4), (fadt + 140, 8), (xsdt + 36, 8), (xsdt + 44, 8)].to_vec();
    Set { bytes, root, tables, pointers }
}

/// Writes the tables into `ram`; `interrupts` names the line of each PCI device (by its device number).
pub fn write(ram: &mut [u8], interrupts: &[(u8, u8)], cpus: u8) -> Result<(), &'static str> {
    let first = BASE + 64; // the root pointer comes first
    let set = set(first as u32, interrupts, DEVICES, cpus);
    let end = first + set.bytes.len();
    ram.get_mut(first..end).filter(|_| end <= END).ok_or("no room for the ACPI tables")?.copy_from_slice(&set.bytes);
    ram.get_mut(BASE..BASE + 36).ok_or("no room for the ACPI tables")?.copy_from_slice(&set.root);
    Ok(())
}

/// The files of the firmware's table loader (QEMU's `etc/table-loader`): the firmware places the tables where it
/// likes, adds that address to the pointers and computes the checksums.
pub struct Linked {
    pub tables: Vec<u8>,
    pub root: Vec<u8>,
    pub loader: Vec<u8>,
}

const TABLES_FILE: &[u8] = b"etc/acpi/tables";
const ROOT_FILE: &[u8] = b"etc/acpi/rsdp";
const ALLOCATE: u32 = 1;
const ADD_POINTER: u32 = 2;
const ADD_CHECKSUM: u32 = 3;

/// One command of the loader, 128 bytes: the command, then its fields.
fn command(kind: u32, fields: &[&[u8]]) -> Vec<u8> {
    let mut c = kind.to_le_bytes().to_vec();
    fields.iter().for_each(|f| c.extend_from_slice(f));
    c.resize(128, 0);
    c
}

fn file(name: &[u8]) -> [u8; 56] {
    let mut field = [0; 56];
    field[..name.len()].copy_from_slice(name);
    field
}

/// `devices` is where the addresses of PCI devices begin (the firmware chooses them).
pub fn linked(interrupts: &[(u8, u8)], devices: u32, cpus: u8) -> Linked {
    let mut set = set(0, interrupts, devices, cpus);
    let (tables, root) = (file(TABLES_FILE), file(ROOT_FILE));
    let mut loader = command(ALLOCATE, &[&tables, &64u32.to_le_bytes(), &[1]]); // anywhere below 4 GiB
    loader.extend(command(ALLOCATE, &[&root, &16u32.to_le_bytes(), &[2]]));
    for &(at, width) in &set.pointers {
        loader.extend(command(ADD_POINTER, &[&tables, &tables, &at.to_le_bytes(), &[width]]));
    }
    loader.extend(command(ADD_POINTER, &[&root, &tables, &24u32.to_le_bytes(), &[8]]));
    let mut checksum = |name: &[u8; 56], at: u32, start: u32, length: u32| {
        let fields = [&name[..], &at.to_le_bytes(), &start.to_le_bytes(), &length.to_le_bytes()];
        loader.extend(command(ADD_CHECKSUM, &fields));
    };
    for &(at, length) in &set.tables {
        set.bytes[at as usize + 9] = 0;
        checksum(&tables, at + 9, at, length);
    }
    set.root[8] = 0;
    set.root[32] = 0;
    checksum(&root, 8, 0, 20);
    checksum(&root, 32, 0, 36);
    Linked { tables: set.bytes, root: set.root.to_vec(), loader }
}
