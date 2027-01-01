//! A 64-bit guest that boots Linux (docs/guest.md): up to eight virtual processors (`vcpu.rs`), nested paging, a serial console, the
//! interrupt controllers of a PC with ACPI tables, the timers and virtio disks on a PCI bus; instead of Linux it can
//! start UEFI firmware (`firmware.rs`), which gets its disks on an AHCI controller. No device of the host, and no disk is ever written. The guest is hostile:
//! every exit is handled here or the guest is stopped.

mod acpi;
mod ahci;
mod apic;
mod ata;
mod boot;
mod cmos;
mod cpu;
pub mod find;
mod firmware;
mod fwcfg;
pub(in crate::vm) mod guestmem;
mod i8042;
mod insn;
mod ioapic;
mod irq;
mod lapics;
mod mmio;
mod mtrr;
mod nat;
mod netdev;
mod overlay;
mod pci;
mod pic;
mod piix;
mod pit;
mod ports;
mod queue;
mod ram;
mod reboot;
mod screen;
pub(in crate::vm) mod space;
mod stringio;
mod uart;
mod vcpu;
mod virtio;

use super::hv::{self, Control, Registers};
use crate::cpu as processor;
use crate::cpu::{rdtsc, tsc_per_second};
use crate::sync::{Lock, Mutex};
use crate::task;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use i8042::I8042;
use irq::Irqs;
use lapics::{Lapics, NOWHERE};
use pci::Bus;
use pit::Pit;
use ram::Ram;
use uart::Uart;
use vcpu::Vcpu;

pub use i8042::Report;
pub use lapics::MAX as PROCESSORS_MAX;
pub use nat::{GUEST_MAC, Ip, Nat, Out, PORTS as NAT_PORTS, reachable as nat_reachable};
pub use netdev::Link;
pub use overlay::{Backing, SECTOR};
pub use pci::LINES;
pub use ram::HUGE;
pub use screen::{Frame, Screen};

/// What the command gives the machine to talk to the user.
pub trait Console {
    /// Bytes the guest sent to its serial port.
    fn output(&mut self, bytes: &[u8]);
    /// The next byte typed for the guest.
    fn input(&mut self) -> Option<u8>;
    /// The user wants the guest gone.
    fn stop(&mut self) -> bool;
    /// The next key or mouse report of the window of the guest.
    fn report(&mut self) -> Option<Report> {
        None
    }
    /// The machine is about to start again: what waits for the old one is dropped.
    fn rebooted(&mut self) {}
    /// The picture of the guest, `frame.bytes()` long, handed over now and then.
    fn picture(&mut self, _bytes: &[u8], _frame: Frame) {}
}

/// Bytes of serial output that wait for the screen.
const OUTPUT_MAX: usize = 64 << 10;

/// The small devices outside the PCI bus, behind one lock that is only ever held for a few instructions.
pub(super) struct Legacy {
    irqs: Irqs,
    pit: Pit,
    uart: Uart,
    keys: I8042,
    cmos_index: u8,
    /// What a guest that started firmware tells it; `None` for a Linux kernel started directly.
    firmware: Option<fwcfg::FwCfg>,
    /// The frame buffer in the RAM.
    screen: Option<Frame>,
    output: Vec<u8>,
    /// A line or a lot of output is complete.
    flush: bool,
}

impl Legacy {
    /// The devices of a machine with `cpus` processors as they are at power on.
    fn new(cpus: usize, screen: Option<Frame>, firmware: Option<fwcfg::FwCfg>) -> Legacy {
        let mut irqs = Irqs::new();
        irqs.ioapic.set_id(cpus as u8);
        Legacy {
            irqs,
            pit: Pit::default(),
            uart: Uart::default(),
            keys: I8042::default(),
            cmos_index: 0,
            firmware,
            screen,
            output: Vec::new(),
            flush: false,
        }
    }

    fn serial_line(&mut self, bus: &Lapics) {
        let level = self.uart.interrupting();
        self.irqs.set(4, level, bus);
    }
}

/// What the processors of the guest share.
pub(super) struct Machine {
    ram: Ram,
    bus: Lapics,
    legacy: Lock<Legacy>,
    /// The PCI bus and its devices; held while they read the disks, so waiting for it sleeps.
    pci: Mutex<Bus>,
    has_pci: bool,
    /// `Bus::windows`, as the last write to the bus left them.
    windows: [AtomicU32; pci::WINDOWS],
    firmware: bool,
    started: u64,
    /// Processors that only a message of another one can let go.
    quiet: AtomicU32,
    /// A device may have work for the boot processor.
    attention: AtomicBool,
    stopping: AtomicBool,
    /// Why the machine stopped: the first reason.
    end: Lock<Option<String>>,
}

impl Machine {
    fn memory(&self) -> usize {
        self.ram.mem().len()
    }

    /// Ticks of a clock of `hz` since the start.
    fn ticks(&self, hz: u64) -> u64 {
        let elapsed = rdtsc().saturating_sub(self.started);
        (u128::from(elapsed) * u128::from(hz) / u128::from(tsc_per_second().max(1))) as u64
    }

    /// PIT ticks since the start.
    fn now(&self) -> u64 {
        self.ticks(pit::HZ)
    }

    /// Ticks of the local APICs' timers since the start.
    fn apic_now(&self) -> u64 {
        self.ticks(apic::HZ)
    }

    /// Microseconds until the 8254 interrupts.
    fn until_timer(&self) -> u64 {
        let now = self.now();
        let ticks = self.legacy.lock().pit.until_next(now).unwrap_or(pit::HZ);
        ticks.saturating_mul(1_000_000) / pit::HZ
    }

    /// What the thread of processor `index` sleeps on.
    fn key(&self, index: usize) -> usize {
        self.bus.mailbox(index) as *const _ as usize
    }

    fn stopped(&self) -> bool {
        self.stopping.load(SeqCst)
    }

    /// Ends the machine: every processor leaves the guest.
    fn stop(&self, reason: String) {
        self.end.lock().get_or_insert(reason);
        self.stopping.store(true, SeqCst);
        (0..self.bus.count()).for_each(|i| self.tell(i));
    }

    /// Wakes the thread of processor `index`, or interrupts the core it runs the guest on.
    fn tell(&self, index: usize) {
        let mailbox = self.bus.mailbox(index);
        if mailbox.halted.load(SeqCst) {
            task::wake(self.key(index));
        }
        // one interrupt per entry is enough: whoever takes the id sends it, the processor looks at everything after it
        let host = mailbox.host.swap(NOWHERE, SeqCst);
        if host != NOWHERE {
            let enabled = processor::interrupts_enabled();
            processor::cli(); // the two halves of the command belong together
            processor::reschedule(host);
            if enabled {
                processor::sti();
            }
        }
    }

    /// Tells the processors that got a message, but not `me`, which looks before it goes on.
    fn kick(&self, me: usize) {
        let mut kicks = self.bus.take_kicks() & !(1 << me);
        while kicks != 0 {
            self.tell(kicks.trailing_zeros() as usize);
            kicks &= kicks - 1;
        }
    }

    /// The interrupt lines of the PCI devices follow what a register access did to them.
    fn pci_lines(&self, pci: &mut Bus) {
        pci.lines(|line, level| self.legacy.lock().irqs.set(line, level, &self.bus));
    }

    /// Brings the interrupt lines up to date and hands on what the guest shows; the boot processor's part.
    fn serve(&self, outside: &mut Outside, flush: bool) {
        let Outside { console, backing, link, shown, output, picture } = outside;
        self.attention.store(false, SeqCst);
        if self.has_pci {
            let mut pci = self.pci.lock();
            pci.serve(self.ram.mem(), *backing, *link, |line, level| {
                self.legacy.lock().irqs.set(line, level, &self.bus);
            });
        }
        while let Some(report) = console.report() {
            self.legacy.lock().keys.report(report);
        }
        let now = self.now();
        let mut legacy = self.legacy.lock();
        while legacy.uart.room() {
            let Some(byte) = console.input() else { break };
            legacy.uart.receive(byte);
        }
        let (keyboard, mouse) = legacy.keys.interrupts();
        legacy.irqs.set(1, keyboard, &self.bus);
        legacy.irqs.set(12, mouse, &self.bus);
        if legacy.pit.expired(now) {
            legacy.irqs.pulse(0, &self.bus);
        }
        legacy.serial_line(&self.bus);
        if flush || legacy.flush {
            legacy.flush = false;
            core::mem::swap(&mut legacy.output, output);
        }
        let screen = legacy.screen;
        drop(legacy);
        if !output.is_empty() {
            console.output(output);
            output.clear();
        }
        if let Some(frame) = screen
            && rdtsc().wrapping_sub(*shown) > tsc_per_second() / 30
        {
            *shown = rdtsc();
            // a copy, as the guest draws while it is shown
            if picture.try_reserve(frame.bytes().saturating_sub(picture.len())).is_ok() {
                picture.resize(frame.bytes(), 0);
                if self.ram.mem().read(frame.at, picture) {
                    console.picture(picture, frame);
                }
            }
        }
    }
}

/// The host's side of a running machine, which stays on the thread of the command.
pub(super) struct Outside<'a> {
    console: &'a mut dyn Console,
    backing: &'a mut dyn Backing,
    link: &'a mut dyn Link,
    /// When the picture was shown last (TSC).
    shown: u64,
    /// The serial output on its way to the screen.
    output: Vec<u8>,
    /// The copy of the picture that is shown.
    picture: Vec<u8>,
}

pub struct Guest {
    boot: Vcpu,
    /// The other processors, which wait for the boot processor to start them.
    others: Vec<Vcpu>,
}

impl Guest {
    /// A guest with `bytes` of memory (a multiple of 2 MiB) and `cpus` processors, ready to start the Linux kernel. It
    /// has a disk per entry of `disks` (its size in sectors); what it writes to them may take `overlay` bytes.
    pub fn linux(
        bytes: usize,
        kernel: &[u8],
        initrd: &[u8],
        cmdline: &str,
        disks: &[u64],
        overlay: usize,
        screen: Option<Screen>,
        network: bool,
        cpus: usize,
    ) -> Result<Guest, &'static str> {
        hv::available()?;
        let cpus = cpus.clamp(1, lapics::MAX);
        let mut ram = Ram::new(bytes)?;
        let entry = boot::load(ram.bytes(), kernel, initrd, cmdline, screen)?;
        let screen = screen.and_then(|s| s.frame(bytes));
        let pci = Bus::new(disks, overlay, network);
        acpi::write(ram.bytes(), &pci.interrupts(), cpus as u8)?;
        let mut control = Control::new(ram.root())?;
        control.long_mode(entry.cr3, entry.gdt);
        control.set_instruction(entry.rip);
        control.set_rsp_full(entry.rsp);
        let registers = Registers { rsi: entry.rsi, ..Registers::default() };
        Guest::assemble(control, registers, ram, pci, cpus, screen, None)
    }

    /// The machine around a prepared boot processor and memory.
    fn assemble(
        control: Control,
        registers: Registers,
        ram: Ram,
        pci: Bus,
        cpus: usize,
        screen: Option<Frame>,
        firmware: Option<fwcfg::FwCfg>,
    ) -> Result<Guest, &'static str> {
        let has_firmware = firmware.is_some();
        let legacy = Legacy::new(cpus, screen, firmware);
        let shared = Arc::new(Machine {
            ram,
            bus: Lapics::new(cpus),
            has_pci: !pci.is_empty(),
            windows: core::array::from_fn(|_| AtomicU32::new(0)),
            legacy: Lock::new(legacy),
            pci: Mutex::new(pci),
            firmware: has_firmware,
            started: rdtsc(),
            quiet: AtomicU32::new(0),
            attention: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            end: Lock::new(None),
        });
        shared.publish_ports(&shared.pci.lock());
        let others = Guest::secondaries(&shared)?;
        Ok(Guest { boot: Vcpu::new(0, control, registers, shared), others })
    }

    pub fn memory(&self) -> usize {
        self.boot.shared.memory()
    }

    /// Runs the guest until it ends; why it did.
    pub fn run(&mut self, console: &mut dyn Console, backing: &mut dyn Backing, link: &mut dyn Link) -> String {
        let mut outside = Outside { console, backing, link, shown: 0, output: Vec::new(), picture: Vec::new() };
        loop {
            // every further processor gets a thread, which the scheduler spreads over the host's cores
            let threads: Vec<task::Handle> =
                self.others.drain(..).map(|mut other| task::spawn(move || other.run(None))).collect();
            self.boot.run(Some(&mut outside));
            threads.iter().for_each(task::Handle::join);
            let rest = core::mem::take(&mut self.boot.shared.legacy.lock().output);
            if !rest.is_empty() {
                outside.console.output(&rest);
            }
            let end = self.boot.shared.end.lock().take().unwrap_or_default();
            if !self.boot.shared.firmware || end != ports::REBOOTED {
                return end;
            }
            // the time limit and Ctrl+] hold across reboots: the processor looks before it enters the guest
            outside.console.rebooted();
            outside.console.output(b"\nguest: the guest rebooted\n");
            if let Err(e) = self.reboot() {
                return e.into();
            }
        }
    }
}
