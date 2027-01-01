//! What firmware needs of the guest: the page walk, the string port instructions, the south bridge, the firmware
//! configuration device (with the picture it can set up) and the table loader's ACPI files.

#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/acpi.rs"]
mod acpi;
#[path = "../../../../kernel/src/vm/guest/fwcfg.rs"]
mod fwcfg;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/guestmem.rs"]
pub mod guestmem;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/insn.rs"]
mod insn;
#[path = "../../../../kernel/src/vm/guest/mtrr.rs"]
mod mtrr;
#[path = "../../../../kernel/src/vm/guest/piix.rs"]
mod piix;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/screen.rs"]
mod screen;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/space.rs"]
mod space;

use guestmem::Mem;
use space::{Paging, Space};

fn put(memory: &mut [u8], at: usize, value: u64) {
    memory[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

#[test]
fn guest_addresses_are_walked_with_their_rights() {
    let (mut ram, mut rom) = (vec![0u8; 0x8000], vec![0u8; 0x1000]);
    // 4 levels: the first page read only and for the kernel, the second for everybody
    put(&mut ram, 0x1000, 0x2007);
    put(&mut ram, 0x2000, 0x3007);
    put(&mut ram, 0x3000, 0x4007);
    put(&mut ram, 0x4000, 0x5001);
    put(&mut ram, 0x4008, 0x6007);
    let mut space = Space { ram: Mem::new(&mut ram), rom: Mem::new(&mut rom) };
    let long = Paging { cr0: 1 << 31, cr3: 0x1000, cr4: 1 << 5, efer: 1 << 10 };
    assert_eq!(long.translate(&mut space, 0x123, false, false), Ok(0x5123));
    assert_eq!(long.translate(&mut space, 0x123, true, false), Ok(0x5123), "CR0.WP is clear");
    assert_eq!(long.translate(&mut space, 0x123, false, true), Err(5));
    let protected = Paging { cr0: 1 << 31 | 1 << 16, ..long };
    assert_eq!(protected.translate(&mut space, 0x123, true, false), Err(3));
    assert_eq!(long.translate(&mut space, 0x1001, true, true), Ok(0x6001));
    assert_eq!(long.translate(&mut space, 0x2000, true, false), Err(2));
    // an access in the processor's place marks the entries it went through
    assert_eq!(long.access(&space, 0x1001, true, true), Ok(0x6001));
    let mut marks = [0; 2];
    assert!(space.read(0x1000, &mut marks[..1]) && space.read(0x4008, &mut marks[1..]));
    assert_eq!(marks, [0x27, 0x67], "accessed on the way, dirty at the page");
    // tables that point out of the guest's memory, and no paging
    let lost = Paging { cr3: 0xFFFF_F000_0000, ..long };
    assert_eq!(lost.translate(&mut space, 0, false, false), Err(0));
    let off = Paging { cr0: 0, ..long };
    assert_eq!(off.translate(&mut space, 0x1_2345_6789, false, false), Ok(0x2345_6789));
    // the firmware ends at 4 GiB; nothing reaches across its ends
    assert!(space.read(0xFFFF_F000, &mut [0; 0x1000]));
    let lost = |at, length: usize| !space.read(at, &mut vec![0; length]);
    assert!(lost(0xFFFF_FFFF, 2) && lost(0x7FFF, 2) && lost(u64::MAX, 1));
}

#[test]
fn string_port_instructions_are_decoded() {
    let string = |out, size, repeat, address, segment| Some(insn::StringIo { out, size, repeat, address, segment });
    // rep insb (64 bit), rep outsw, gs: outsd (32 bit), a16 insw in real mode
    assert_eq!(insn::decode_string(&[0xF3, 0x6C], true, false), string(false, 1, true, 8, 0));
    assert_eq!(insn::decode_string(&[0x66, 0xF3, 0x6F], true, false), string(true, 2, true, 8, 3));
    assert_eq!(insn::decode_string(&[0x65, 0x6F], false, true), string(true, 4, false, 4, 5));
    assert_eq!(insn::decode_string(&[0x26, 0x6D], false, false), string(false, 2, false, 2, 0));
    assert_eq!(insn::decode_string(&[0x67, 0x66, 0x6D], false, false), string(false, 4, false, 4, 0));
    assert_eq!(insn::decode_string(&[0xEE], true, false), None);
    assert_eq!(insn::decode_string(&[0xF3; 20], true, false), None);
}

#[test]
fn the_south_bridge_moves_the_power_ports() {
    let mut south = piix::Piix::default();
    assert_eq!((south.read(0, 0), south.read(3, 0), south.read(1, 0)), (0x7000_8086, 0x7113_8086, u32::MAX));
    assert_eq!(piix::power_port(south.power_base(), 0xB008), 0xB008);
    south.write(3, 0x40, 0xB000);
    south.write(3, 0x80, 1);
    assert_eq!(
        (
            piix::power_port(south.power_base(), 0xB008),
            piix::power_port(south.power_base(), 0xB010),
            piix::power_port(south.power_base(), 0x3F8)
        ),
        (0x608, 0xB010, 0x3F8)
    );
}

fn item(device: &mut fwcfg::FwCfg, key: u16, length: usize) -> Vec<u8> {
    device.select(key);
    (0..length).map(|_| device.read()).collect()
}

fn word(data: &[u8], at: usize) -> usize {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize
}

#[test]
fn the_firmware_reads_memory_and_tables_and_the_loader_links_them() {
    let mut device = fwcfg::FwCfg::new(256 << 20, &[(2, 5)], false, 4);
    assert_eq!(item(&mut device, 0, 5), b"QEMU\0");
    let directory = item(&mut device, 0x19, 4 + 64 * 4);
    assert_eq!(directory[..4], [0, 0, 0, 4]);
    let mut files = std::collections::HashMap::new();
    for entry in directory[4..].chunks(64) {
        let length = u32::from_be_bytes(entry[..4].try_into().unwrap()) as usize;
        let key = u16::from_be_bytes([entry[4], entry[5]]);
        let name = String::from_utf8(entry[8..].iter().copied().take_while(|&b| b != 0).collect()).unwrap();
        files.insert(name, item(&mut device, key, length));
    }
    assert_eq!(files["etc/e820"][8..16], (256u64 << 20).to_le_bytes());
    // carry out the loader as the firmware does, at made-up addresses
    let place = |name: &[u8]| if name.starts_with(b"etc/acpi/tables") { 0x10_0000u64 } else { 0xF_0000 };
    let mut tables = files["etc/acpi/tables"].clone();
    let mut root = files["etc/acpi/rsdp"].clone();
    for c in files["etc/table-loader"].chunks(128) {
        let into_tables = c[4..].starts_with(b"etc/acpi/tables");
        let target = if into_tables { &mut tables } else { &mut root };
        match word(c, 0) {
            1 => {}
            2 => {
                let (at, width) = (word(c, 116), usize::from(c[120]));
                let mut value = [0; 8];
                value[..width].copy_from_slice(&target[at..at + width]);
                let value = u64::from_le_bytes(value) + place(&c[60..]);
                target[at..at + width].copy_from_slice(&value.to_le_bytes()[..width]);
            }
            3 => {
                let (at, start, length) = (word(c, 60), word(c, 64), word(c, 68));
                let sum = target[start..start + length].iter().fold(0u8, |s, &b| s.wrapping_add(b));
                target[at] = 0u8.wrapping_sub(sum);
            }
            other => panic!("command {other}"),
        }
    }
    let at = |address: u64| (address - 0x10_0000) as usize;
    let checked = |address: u64, signature: &[u8]| {
        let t = &tables[at(address)..][..word(&tables, at(address) + 4)];
        assert_eq!(&t[..4], signature);
        assert_eq!(t.iter().fold(0u8, |s, &b| s.wrapping_add(b)), 0, "checksum");
        t.to_vec()
    };
    assert_eq!(root.iter().fold(0u8, |s, &b| s.wrapping_add(b)), 0);
    let list = checked(u64::from_le_bytes(root[24..32].try_into().unwrap()), b"XSDT");
    let fadt = checked(u64::from_le_bytes(list[36..44].try_into().unwrap()), b"FACP");
    checked(u64::from_le_bytes(list[44..52].try_into().unwrap()), b"APIC");
    checked(word(&fadt, 40) as u64, b"DSDT");
    assert_eq!(&tables[at(word(&fadt, 36) as u64)..][..4], b"FACS");
    // unknown items are empty
    assert_eq!(item(&mut device, 0x1234, 3), [0, 0, 0]);
}

/// A ramfb configuration as OVMF writes it.
fn ramfb(at: u64, format: u32, width: u32, height: u32, stride: u32) -> Vec<u8> {
    let mut c = at.to_be_bytes().to_vec();
    for value in [format, 0, width, height, stride] {
        c.extend_from_slice(&value.to_be_bytes());
    }
    c
}

#[test]
fn the_firmware_sets_up_a_picture_only_inside_the_memory() {
    const XR24: u32 = 0x3432_5258;
    const RAM: usize = 64 << 20;
    let frame = |config: Vec<u8>| screen::ramfb(&config, RAM);
    let good = frame(ramfb(0x100_0000, XR24, 1024, 768, 4096)).unwrap();
    assert_eq!((good.at, good.width, good.height, good.bytes()), (0x100_0000, 1024, 768, 4096 * 768));
    // the last line that fits, and one byte too far
    assert!(frame(ramfb((RAM - 4096 * 768) as u64, XR24, 1024, 768, 4096)).is_some());
    assert!(frame(ramfb((RAM - 4096 * 768 + 1) as u64, XR24, 1024, 768, 4096)).is_none());
    for hostile in [
        ramfb(0, XR24, 1024, 768, 4096),
        ramfb(u64::MAX, XR24, 1024, 768, 4096),
        ramfb(0x100_0000, 0, 1024, 768, 4096),
        ramfb(0x100_0000, XR24, u32::MAX, 768, 4096),
        ramfb(0x100_0000, XR24, 1024, u32::MAX, 4096),
        ramfb(0x100_0000, XR24, 0, 0, 0),
        ramfb(0x100_0000, XR24, 1024, 768, 4092),
        ramfb(0x100_0000, XR24, 1024, 768, 4097),
        ramfb(0x100_0000, XR24, 1024, 768, u32::MAX - 3),
        vec![0; 27],
    ] {
        assert!(screen::ramfb(&hostile, RAM).is_none(), "{hostile:?}");
    }
}

#[test]
fn only_the_picture_can_be_written() {
    let mut without = fwcfg::FwCfg::new(256 << 20, &[], false, 1);
    let mut with = fwcfg::FwCfg::new(256 << 20, &[], true, 1);
    let directory = item(&mut with, 0x19, 4 + 64 * 5);
    assert_eq!(directory[..4], [0, 0, 0, 5]);
    let key = u16::from_be_bytes([directory[4 + 64 * 4 + 4], directory[4 + 64 * 4 + 5]]);
    assert_eq!(&directory[4 + 64 * 4 + 8..][..10], b"etc/ramfb\0");
    for device in [&mut without, &mut with] {
        device.select(0x19);
        assert!((0..100).all(|_| device.write(0xFF).is_none()));
    }
    without.select(key);
    assert!((0..100).all(|_| without.write(0xFF).is_none()));
    with.select(key);
    let written: Vec<bool> = (0..40).map(|i| with.write(i).is_some()).collect();
    assert_eq!(written.iter().position(|&done| done), Some(27));
    assert_eq!(written.iter().filter(|&&done| done).count(), 1, "nothing past the end");
    assert_eq!(item(&mut with, key, 3), [0, 1, 2]);
}

#[test]
fn the_tables_name_the_keyboard_and_the_mouse() {
    let tables = acpi::linked(&[(2, 5)], 0x8000_0000, 1).tables;
    for id in [0x0303_D041u32, 0x130F_D041] {
        assert!(tables.windows(4).any(|w| w == id.to_le_bytes()), "{id:#x}");
    }
}

#[test]
fn memory_type_registers_keep_what_is_valid() {
    let mut m = mtrr::Mtrr::default();
    assert_eq!(m.read(0xFE), Some(0x508));
    assert_eq!(m.read(0x2FF), Some(0));
    assert_eq!(m.write(0xFE, 0), Some(false));
    assert_eq!(m.write(0x2FF, 0xC06), Some(true));
    // an unknown type and a reserved bit
    assert_eq!(m.write(0x2FF, 0x802), Some(false));
    assert_eq!(m.write(0x2FF, 0x1006), Some(false));
    assert_eq!(m.read(0x2FF), Some(0xC06));
    assert_eq!(m.write(0x26F, 0x0606_0606_0505_0404), Some(true));
    assert_eq!(m.write(0x250, 0x0700), Some(false));
    assert_eq!(m.read(0x26F), Some(0x0606_0606_0505_0404));
    assert_eq!(m.write(0x200, 0x8000_0006), Some(true));
    assert_eq!(m.write(0x200, 0x8000_0003), Some(false));
    assert_eq!(m.write(0x20F, 0xFFFF_F000_0800), Some(true));
    assert_eq!(m.write(0x201, 0x801), Some(false));
    assert_eq!(m.read(0x20F), Some(0xFFFF_F000_0800));
    // none of these registers
    assert_eq!((m.read(0x210), m.write(0x1B, 1)), (None, None));
}

#[test]
fn writes_of_cr8_name_their_register() {
    assert_eq!(insn::decode_cr8_write(&[0x44, 0x0F, 0x22, 0xC0, 0x90]), Some((0, 4)));
    assert_eq!(insn::decode_cr8_write(&[0x45, 0x0F, 0x22, 0xC7]), Some((15, 4)));
    // CR9, CR0, a load and a cut off instruction
    assert_eq!(insn::decode_cr8_write(&[0x44, 0x0F, 0x22, 0xC8]), None);
    assert_eq!(insn::decode_cr8_write(&[0x40, 0x0F, 0x22, 0xC0]), None);
    assert_eq!(insn::decode_cr8_write(&[0x44, 0x0F, 0x20, 0xC0]), None);
    assert_eq!(insn::decode_cr8_write(&[0x44, 0x0F, 0x22]), None);
}
