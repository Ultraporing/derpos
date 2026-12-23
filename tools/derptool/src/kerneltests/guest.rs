//! The guest's boot loader, interrupt controllers, timer and serial port.

#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/boot.rs"]
mod boot;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/pic.rs"]
mod pic;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/pit.rs"]
mod pit;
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
    let e = boot::load(&mut ram, &image(), &[7; 5000], "console=ttyS0").unwrap();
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
            let _ = boot::load(&mut ram, &k, &[1; 100], "x");
            for wide in [4, 8] {
                k[at..at + wide].fill(byte);
                let _ = boot::load(&mut ram, &k, &[1; 100], "x");
            }
        }
    }
    for length in (0..0x1000).step_by(7) {
        let _ = boot::load(&mut ram, &image()[..length], &[], "");
    }
    assert!(boot::load(&mut ram, &image(), &vec![0; RAM], "").is_err());
    assert!(boot::load(&mut ram, &image(), &[], &"a".repeat(4096)).is_err());
    assert!(boot::load(&mut ram[..16 << 20], &image(), &[], "").is_err());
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
