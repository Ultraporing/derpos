//! The guest's interrupt controllers in memory, its instruction decoder and its ACPI tables.

#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/acpi.rs"]
mod acpi;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/apic.rs"]
mod apic;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/insn.rs"]
mod insn;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/ioapic.rs"]
mod ioapic;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/irq.rs"]
mod irq;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/lapics.rs"]
mod lapics;
#[allow(dead_code)]
#[path = "../../../../kernel/src/vm/guest/pic.rs"]
mod pic;

use insn::{Instruction, Operation, Source, decode, loaded};
use lapics::{Events, Lapics};

#[test]
fn register_accesses_are_decoded() {
    let store = |index, size, length| {
        Some(Instruction { operation: Operation::Store(Source::Register { index, high: false }), size, length })
    };
    // mov [rdi], esi; mov [rip+x], r8d; mov [rax+rcx*4+8], ax
    assert_eq!(decode(&[0x89, 0x37], true), store(6, 4, 2));
    assert_eq!(decode(&[0x44, 0x89, 0x05, 1, 2, 3, 4], true), store(8, 4, 7));
    assert_eq!(decode(&[0x66, 0x89, 0x44, 0x88, 0x08], true), store(0, 2, 5));
    // mov dword [0xfee000b0] (a SIB without base), 0
    let immediate = decode(&[0xC7, 0x04, 0x25, 0xB0, 0, 0xE0, 0xFE, 0, 0, 0, 0], true).unwrap();
    assert_eq!((immediate.operation, immediate.length), (Operation::Store(Source::Immediate(0)), 11));
    let load = decode(&[0x8B, 0x80, 0x20, 0, 0, 0], true).unwrap();
    assert_eq!(load.operation, Operation::Load { index: 0, high: false, width: 4, signed: false });
    // movzx eax, byte [rbx]; mov ah, [rbx] without and mov sil, [rbx] with REX
    assert_eq!(decode(&[0x0F, 0xB6, 0x03], true).map(|i| (i.size, i.length)), Some((1, 3)));
    let high = decode(&[0x8A, 0x23], true).unwrap().operation;
    assert_eq!(high, Operation::Load { index: 0, high: true, width: 1, signed: false });
    let sil = decode(&[0x40, 0x8A, 0x33], true).unwrap().operation;
    assert_eq!(sil, Operation::Load { index: 6, high: false, width: 1, signed: false });
    // 32 bit code: 0x40 is INC there
    assert_eq!(decode(&[0x40, 0x89, 0x03], false), None);
    assert_eq!(decode(&[0xA1, 0, 0, 0xE0, 0xFE], false).map(|i| i.length), Some(5));
}

#[test]
fn hostile_code_is_refused() {
    for code in [&[][..], &[0x66; 20], &[0x89], &[0x89, 0xC0], &[0xF3, 0xA5], &[0x87, 0x03], &[0xC7, 0x0B, 0, 0, 0, 0]]
    {
        assert_eq!(decode(code, true), None, "{code:x?}");
    }
    // every pair of first bytes, with anything behind: no panic, never more than 15 bytes
    for first in 0..=255u8 {
        for second in 0..=255u8 {
            let mut code = [0xFF; 16];
            (code[0], code[1]) = (first, second);
            for long in [false, true] {
                assert!(decode(&code, long).is_none_or(|i| i.length <= 15));
            }
        }
    }
}

#[test]
fn loads_merge_like_the_processor() {
    let old = 0x1111_2222_3333_4444;
    assert_eq!(loaded(old, 0xAB, 1, 1, false, false), 0x1111_2222_3333_44AB);
    assert_eq!(loaded(old, 0xAB, 1, 1, true, false), 0x1111_2222_3333_AB44);
    assert_eq!(loaded(old, 0x80, 1, 4, false, true), 0xFFFF_FF80);
    assert_eq!(loaded(old, 0x1_8000_0001, 4, 4, false, false), 0x8000_0001);
}

fn enabled() -> apic::Apic {
    let mut a = apic::Apic::default();
    a.write(0xF0, 0x1FF, 0);
    a
}

#[test]
fn the_apic_orders_interrupts_by_priority() {
    let mut a = enabled();
    a.deliver(0x31, false);
    a.deliver(0x45, false);
    assert_eq!(a.accept(), Some(0x45));
    assert_eq!(a.pending(), None, "a lower class waits for the end of the higher one");
    a.write(0xB0, 0, 0);
    a.write(0x80, 0x30, 0);
    assert_eq!((a.pending(), a.held_class()), (None, Some(3)));
    a.write(0x80, 0x20, 0);
    assert_eq!(a.accept(), Some(0x31));
    // off: nothing arrives, the old controllers pass
    a.write(0xF0, 0xFF, 0);
    a.deliver(0x60, false);
    assert!(a.pending().is_none() && a.external());
}

#[test]
fn the_apic_timer_counts_down_and_interrupts() {
    let mut a = enabled();
    a.write(0x3E0, 0xB, 0); // divide by 1
    a.write(0x320, 0x20030, 0); // periodic, vector 0x30
    a.write(0x380, 1000, 0);
    assert_eq!((a.read(0x390, 250), a.until_next(250)), (750, Some(750)));
    a.tick(2500);
    assert_eq!(a.accept(), Some(0x30));
    a.write(0xB0, 0, 0);
    a.tick(2600);
    assert_eq!(a.pending(), None, "missed periods count once");
    a.write(0x320, 0x30, 0); // one shot
    a.write(0x3E0, 0, 0); // divide by 2
    a.write(0x380, u32::MAX, 0);
    assert_eq!(a.read(0x390, 10), u32::MAX - 5);
    assert_eq!(a.until_next(10), Some(u64::from(u32::MAX) * 2 - 10));
}

#[test]
fn the_apic_timer_keeps_its_count_over_divider_and_mode_writes() {
    let mut a = enabled();
    a.write(0x3E0, 0xB, 0); // divide by 1
    a.write(0x320, 0x30, 0); // one shot
    a.write(0x380, 1000, 0);
    a.write(0x3E0, 0, 400); // divide by 2
    assert_eq!((a.read(0x390, 400), a.until_next(400)), (600, Some(1200)));
    a.write(0x320, 0x20030, 500); // periodic
    assert_eq!((a.read(0x390, 500), a.until_next(500)), (550, Some(1100)));
    // one that ran out stays stopped
    a.write(0x320, 0x30, 500);
    a.tick(1600);
    assert_eq!(a.accept(), Some(0x30));
    a.write(0xB0, 0, 1600);
    a.write(0x320, 0x20030, 2000);
    a.tick(100_000);
    assert_eq!((a.read(0x390, 100_000), a.until_next(100_000), a.pending()), (0, None, None));
    // a count that is further than the time passed
    a.write(0x380, 1000, 0);
    a.write(0x3E0, 0x8, 2); // divide by 32
    a.write(0x3E0, 0xA, 2); // divide by 128
    assert_eq!(a.read(0x390, 2), 999);
}

/// The interrupt lines with one processor, whose APIC is `enabled` (or still off).
fn lines(enabled: bool) -> (irq::Irqs, Lapics, apic::Apic) {
    let mut a = apic::Apic::default();
    if enabled {
        a.write(0xF0, 0x1FF, 0);
    }
    let bus = Lapics::new(1);
    bus.publish(0, &a);
    (irq::Irqs::new(), bus, a)
}

/// The next vector the processor takes from the I/O APIC.
fn taken(bus: &Lapics, a: &mut apic::Apic) -> Option<u8> {
    bus.take(0, a);
    a.accept()
}

/// The guest ends the interrupt: the level triggered vector, if it was one.
fn end(irqs: &mut irq::Irqs, bus: &Lapics, a: &mut apic::Apic) -> bool {
    let Some(apic::Written::Ended(vector)) = a.write(0xB0, 0, 0) else { return false };
    irqs.ioapic.end(vector, bus);
    true
}

#[test]
fn a_level_line_refused_by_the_apic_is_not_lost() {
    let (mut irqs, bus, mut a) = lines(false);
    irqs.ioapic.write(0, 0x10 + 2 * 5, &bus);
    irqs.ioapic.write(0x10, 0x8040, &bus);
    irqs.set(5, true, &bus); // the local APIC is still off
    a.write(0xF0, 0x1FF, 0);
    bus.publish(0, &a);
    irqs.set(5, false, &bus);
    irqs.set(5, true, &bus);
    assert_eq!(taken(&bus, &mut a), Some(0x40));
}

#[test]
fn a_level_line_interrupts_again_after_the_end() {
    let (mut irqs, bus, mut a) = lines(true);
    irqs.ioapic.write(0, 0x10 + 2 * 5, &bus);
    irqs.ioapic.write(0x10, 0x8040, &bus); // level, vector 0x40
    irqs.set(5, true, &bus);
    assert_eq!(taken(&bus, &mut a), Some(0x40));
    assert!(end(&mut irqs, &bus, &mut a));
    assert_eq!(taken(&bus, &mut a), Some(0x40), "the line is still up");
    irqs.set(5, false, &bus);
    assert!(end(&mut irqs, &bus, &mut a));
    assert_eq!(taken(&bus, &mut a), None);
    // pin 2 is the timer
    irqs.ioapic.write(0, 0x10 + 2 * 2, &bus);
    irqs.ioapic.write(0x10, 0x30, &bus);
    irqs.pulse(0, &bus);
    assert_eq!(taken(&bus, &mut a), Some(0x30));
    // hostile selectors
    for select in 0..=255 {
        irqs.ioapic.write(0, select, &bus);
        irqs.ioapic.write(0x10, u32::MAX, &bus);
        irqs.ioapic.read(0x10);
    }
}

/// Four processors with their APICs on and logical ids of the flat model, as Linux and Windows set them.
fn four() -> (Lapics, Vec<apic::Apic>) {
    let bus = Lapics::new(4);
    let apics = (0..4u8)
        .map(|i| {
            let mut a = apic::Apic::new(i);
            a.write(0xF0, 0x1FF, 0);
            a.write(0xD0, 1 << (24 + i), 0);
            bus.publish(i.into(), &a);
            a
        })
        .collect();
    (bus, apics)
}

fn vectors(bus: &Lapics, apics: &mut [apic::Apic]) -> Vec<Option<u8>> {
    let take = |(i, a): (usize, &mut apic::Apic)| {
        bus.take(i, a);
        let vector = a.accept();
        if vector.is_some() {
            a.write(0xB0, 0, 0);
        }
        vector
    };
    apics.iter_mut().enumerate().map(take).collect()
}

#[test]
fn interrupt_commands_reach_the_processors_they_name() {
    let (bus, mut apics) = four();
    assert_eq!(apics[2].read(0x20, 0), 2 << 24);
    let (some, none) = (Some(0x40), None);
    bus.send(0, 0x40, 2);
    assert_eq!(bus.take_kicks(), 0b100);
    assert_eq!(vectors(&bus, &mut apics), [none, none, some, none]);
    bus.send(1, 0x40 | 3 << 18, 0); // all but itself
    assert_eq!(vectors(&bus, &mut apics), [some, none, some, some]);
    bus.send(1, 0x40 | 1 << 18, 0); // itself
    assert_eq!(vectors(&bus, &mut apics), [none, some, none, none]);
    bus.send(0, 0x40 | 1 << 11, 0b1010); // logical
    assert_eq!(vectors(&bus, &mut apics), [none, some, none, some]);
    bus.send(0, 0x140 | 1 << 11, 0b1010); // lowest priority: one of them
    assert_eq!(vectors(&bus, &mut apics), [none, some, none, none]);
    bus.send(0, 0x40, 0xFF);
    assert_eq!(vectors(&bus, &mut apics), [some; 4]);
    bus.send(0, 0x40, 9); // nobody
    assert_eq!(vectors(&bus, &mut apics), [none; 4]);
}

#[test]
fn init_start_up_and_nmi_messages_wait_for_their_processor() {
    let (bus, mut apics) = four();
    bus.send(0, 0x4600 | 0x99, 1); // a start-up message before INIT is stale
    bus.send(0, 0xC500, 1); // INIT
    bus.send(0, 0x8500, 1); // INIT level de-assert: nothing
    assert!(bus.pending(1) && bus.any_event() && !bus.pending(2));
    assert_eq!(bus.take(1, &mut apics[1]), Events { nmi: false, init: true, startup: None });
    bus.send(0, 0x4600 | 0x10, 1);
    bus.send(0, 0x4600 | 0x12, 1); // the second one counts if the first was not seen
    bus.send(0, 0x4400, 1);
    assert_eq!(bus.take(1, &mut apics[1]), Events { nmi: true, init: false, startup: Some(0x12) });
    assert!(!bus.pending(1) && !bus.any_event());
    // hostile commands: nothing breaks
    for command in 0..1 << 20 {
        bus.send(3, command, command as u8);
    }
    bus.take(0, &mut apics[0]);
}

fn table<'a>(ram: &'a [u8], at: u64, signature: &[u8]) -> &'a [u8] {
    let at = at as usize;
    let length = u32::from_le_bytes(ram[at + 4..at + 8].try_into().unwrap()) as usize;
    let t = &ram[at..at + length];
    assert_eq!(&t[..4], signature);
    assert_eq!(t.iter().fold(0u8, |s, &b| s.wrapping_add(b)), 0, "checksum");
    t
}

#[test]
fn the_acpi_tables_point_at_each_other() {
    let mut ram = vec![0u8; 1 << 20];
    acpi::write(&mut ram, &[(1, 5), (2, 9), (3, 3)], 4).unwrap();
    let root = &ram[acpi::BASE..acpi::BASE + 36];
    assert_eq!(&root[..8], b"RSD PTR ");
    assert_eq!(root.iter().fold(0u8, |s, &b| s.wrapping_add(b)), 0);
    let at = |b: &[u8]| u64::from_le_bytes(b.try_into().unwrap());
    let list = table(&ram, at(&root[24..32]), b"XSDT");
    let fadt = table(&ram, at(&list[36..44]), b"FACP");
    let madt = table(&ram, at(&list[44..52]), b"APIC");
    // a local APIC entry per processor
    assert_eq!(
        madt[44..].chunks(8).take(4).map(|e| (e[0], e[3])).collect::<Vec<_>>(),
        [(0, 0), (0, 1), (0, 2), (0, 3)]
    );
    let dsdt = table(&ram, at(&fadt[140..148]), b"DSDT");
    assert!(dsdt.windows(4).any(|w| w == b"_PRT"));
    assert!(acpi::write(&mut [0u8; 100], &[], 1).is_err());
}
