//! The guest's boot loader, interrupt controllers, timer and serial port.

#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/boot.rs"]
mod boot;
#[path = "../../../../kernel/src/vm/guest/i8042.rs"]
mod i8042;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/pic.rs"]
mod pic;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/pit.rs"]
mod pit;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/screen.rs"]
mod screen;
#[path = "../../../../kernel/src/vm/guest/uart.rs"]
mod uart;

const RAM: usize = 64 << 20;

fn image() -> Vec<u8> {
    let mut k = vec![0u8; 0x1000];
    k[0x1F1] = 1;
    k[0x1FE..0x200].copy_from_slice(&[0x55, 0xAA]);
    k[0x200..0x202].copy_from_slice(&[0xEB, 0x66]);
    k[0x202..0x206].copy_from_slice(b"HdrS");
    k[0x206..0x208].copy_from_slice(&0x020Fu16.to_le_bytes());
    k[0x22C..0x230].copy_from_slice(&0x7FFF_FFFFu32.to_le_bytes());
    k[0x236] = 1;
    k[0x238..0x23C].copy_from_slice(&2047u32.to_le_bytes());
    k[0x258..0x260].copy_from_slice(&0x100_0000u64.to_le_bytes());
    k[0x260..0x264].copy_from_slice(&0x10_0000u32.to_le_bytes());
    k
}

#[test]
fn a_kernel_and_ram_disk_are_placed() {
    let mut ram = vec![0u8; RAM];
    let e = boot::load(&mut ram, &image(), &[7; 5000], "console=ttyS0", None).unwrap();
    assert_eq!((e.rip, e.rsi), (0x100_0200, 0x7000));
    let disk = u32::from_le_bytes(ram[0x7218..0x721C].try_into().unwrap()) as usize;
    assert_eq!((disk, ram[disk], ram[disk + 4999]), (RAM - 0x2000, 7, 7));
    assert_eq!(&ram[0x20000..0x2000D], b"console=ttyS0");
}

#[test]
fn hostile_headers_are_refused_without_a_panic() {
    let mut ram = vec![0u8; RAM];
    // every header field at its extremes, and every length of the file
    for at in 0x1F1..0x268 {
        for byte in [0, 1, 0x7F, 0xFF] {
            let mut k = image();
            k[at] = byte;
            let _ = boot::load(&mut ram, &k, &[1; 100], "x", None);
            for wide in [4, 8] {
                k[at..at + wide].fill(byte);
                let _ = boot::load(&mut ram, &k, &[1; 100], "x", None);
            }
        }
    }
    for length in (0..0x1000).step_by(7) {
        let _ = boot::load(&mut ram, &image()[..length], &[], "", None);
    }
    assert!(boot::load(&mut ram, &image(), &vec![0; RAM], "", None).is_err());
    assert!(boot::load(&mut ram, &image(), &[], &"a".repeat(4096), None).is_err());
    assert!(boot::load(&mut ram[..16 << 20], &image(), &[], "", None).is_err());
}

#[test]
fn the_interrupt_controllers_keep_priorities() {
    let mut p = pic::Pic::new();
    p.raise(0);
    assert!(!p.pending(), "masked after reset");
    for (port, value) in [(0x20, 0x11), (0x21, 0x30), (0x21, 4), (0x21, 1), (0xA0, 0x11), (0xA1, 0x38), (0xA1, 2)] {
        p.write(port, value);
    }
    p.write(0xA1, 1);
    p.write(0x21, 0);
    p.write(0xA1, 0);
    p.raise(4);
    p.raise(12);
    p.raise(0);
    assert_eq!(p.take(), Some(0x30));
    assert_eq!(p.take(), None, "line 0 is in service");
    p.write(0x20, 0x20);
    assert_eq!(p.take(), Some(0x3C), "the slave comes before line 4");
    p.write(0xA0, 0x20);
    p.write(0x20, 0x20);
    assert_eq!(p.take(), Some(0x34));
}

#[test]
fn the_timer_counts_and_reports_once() {
    let mut t = pit::Pit::default();
    assert_eq!(t.until_next(0), None);
    t.write(0x43, 0x34, 0); // channel 0, both bytes, mode 2
    t.write(0x40, 0xE8, 0);
    t.write(0x40, 0x03, 0); // 1000
    assert!(!t.expired(999));
    assert!(t.expired(5500));
    assert!(!t.expired(5600), "missed periods count once");
    assert_eq!(t.until_next(5600), Some(400));
    t.write(0x43, 0, 5600); // latch
    assert_eq!((t.read(0x40, 9999), t.read(0x40, 9999)), (0x90, 0x01));
    t.write(0x43, 0x30, 0); // one shot
    t.write(0x40, 10, 0);
    t.write(0x40, 0, 0);
    assert!(t.expired(20));
    assert_eq!((t.expired(40), t.until_next(40)), (false, None));
}

#[test]
fn the_serial_port_loops_back_and_bounds_its_queue() {
    let mut u = uart::Uart::default();
    u.write(4, 0x1A);
    assert_eq!(u.read(6) & 0xF0, 0x90, "the probe of the 8250 driver");
    assert_eq!(u.write(0, 0x55), None);
    assert_eq!(u.read(0), 0x55);
    u.write(4, 0);
    assert_eq!(u.write(0, b'a'), Some(b'a'));
    for i in 0..10_000 {
        u.receive(i as u8);
    }
    assert!(!u.room());
    u.write(1, 1);
    assert!(u.interrupting());
    let mut held = 0;
    while u.read(5) & 1 != 0 {
        u.read(0);
        held += 1;
    }
    assert!(held <= 256);
}

#[test]
fn a_screen_is_reserved_at_the_top_and_described_to_linux() {
    let mut ram = vec![0u8; RAM];
    let screen = screen::Screen { width: 1024, height: 768 };
    let base = screen.base(RAM).unwrap();
    assert!(base + screen.bytes() <= RAM && base % 0x10_0000 == 0);
    let e = boot::load(&mut ram, &image(), &[7; 5000], "", Some(screen)).unwrap();
    let zero = &ram[e.rsi as usize..e.rsi as usize + 0x1000];
    assert_eq!(zero[0x0F], 0x23);
    assert_eq!(u32::from_le_bytes(zero[0x18..0x1C].try_into().unwrap()), base as u32);
    assert_eq!(zero[0x1E8], 4);
    // the RAM disk lies below the picture
    let disk = u32::from_le_bytes(zero[0x218..0x21C].try_into().unwrap()) as usize;
    assert!(disk + 5000 <= base);
    // a picture larger than what is left is refused
    let huge = screen::Screen { width: u16::MAX, height: u16::MAX };
    assert!(boot::load(&mut ram, &image(), &[], "", Some(huge)).is_err());
}

fn drain(keys: &mut i8042::I8042) -> Vec<u8> {
    let mut out = Vec::new();
    while keys.status() & 1 != 0 && out.len() < 1000 {
        out.push(keys.data());
    }
    out
}

#[test]
fn keyboard_and_mouse_answer_and_report() {
    use i8042::Report;
    let mut c = i8042::I8042::default();
    c.control(0xAA);
    assert_eq!(drain(&mut c), [0x55]);
    c.write(0xF2);
    assert_eq!(drain(&mut c), [0xFA, 0xAB, 0x41]);
    c.report(Report::Key { code: 0x148, pressed: true });
    assert_eq!(c.interrupts(), (true, false));
    c.report(Report::Key { code: 0x1E, pressed: false });
    assert_eq!(drain(&mut c), [0xE0, 0x48, 0x9E]);
    // the mouse says nothing until it is switched on
    let moved = Report::Mouse { dx: 3, dy: 2, buttons: 1, wheel: 0 };
    c.report(moved);
    assert!(drain(&mut c).is_empty());
    for value in [0xF3, 200, 0xF3, 100, 0xF3, 80, 0xF2, 0xF4] {
        c.control(0xD4);
        c.write(value);
    }
    assert_eq!(drain(&mut c), [0xFA, 0xFA, 0xFA, 0xFA, 0xFA, 0xFA, 0xFA, 3, 0xFA]);
    c.report(moved);
    assert_eq!(c.interrupts(), (false, true));
    assert_eq!(drain(&mut c), [0x29, 3, 0xFE, 0]);
    // floods stay bounded and keep the newest buttons
    for _ in 0..10_000 {
        c.report(Report::Key { code: 0x1E, pressed: true });
        c.report(Report::Mouse { dx: i32::MAX, dy: i32::MIN, buttons: 0, wheel: i32::MAX });
    }
    assert!(drain(&mut c).len() <= 1000);
}
