//! A 64-bit guest that boots Linux (docs/guest.md): one virtual processor, nested paging, a serial console, the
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
mod i8042;
mod insn;
mod ioapic;
mod irq;
mod mmio;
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
mod screen;
mod space;
mod stringio;
mod uart;
mod virtio;

use super::svm::{self, Control, Registers};
use crate::cpu::{rdtsc, tsc_per_second};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use i8042::I8042;
use irq::Irqs;
use pci::Bus;
use pit::Pit;
use ram::Ram;
use uart::Uart;

pub use i8042::Report;
pub use nat::{Ip, PORTS as NAT_PORTS};
pub use netdev::Link;
pub use overlay::{Backing, SECTOR};
pub use pci::LINES;
pub use ram::HUGE;
pub use screen::Screen;

/// What the command gives the machine to talk to the user.
pub trait Console {
    /// Bytes the guest sent to its serial port.
    fn output(&mut self, bytes: &[u8]);
    /// The next byte typed for the guest.
    fn input(&mut self) -> Option<u8>;
    /// The user wants the guest gone.
    fn stop(&mut self) -> bool;
    /// The guest waits for an interrupt that is at least `microseconds` away.
    fn idle(&mut self, microseconds: u64);
    /// The next key or mouse report of the window of the guest.
    fn report(&mut self) -> Option<Report> {
        None
    }
    /// The picture of the guest (see `Screen`), handed over now and then.
    fn picture(&mut self, _bytes: &[u8]) {}
}

pub struct Guest {
    control: Control,
    registers: Registers,
    ram: Ram,
    irqs: Irqs,
    pit: Pit,
    uart: Uart,
    keys: I8042,
    /// The frame buffer: where it is in `ram` and how long, and when it was shown last (TSC).
    screen: Option<(usize, usize)>,
    shown: u64,
    pci: Bus,
    cmos_index: u8,
    /// What a guest that started firmware tells it; `None` for a Linux kernel started directly.
    firmware: Option<fwcfg::FwCfg>,
    output: Vec<u8>,
    started: u64,
}

impl Guest {
    /// A guest with `bytes` of memory (a multiple of 2 MiB), ready to start the Linux kernel. It has a disk per entry
    /// of `disks` (its size in sectors); what it writes to them may take `overlay` bytes.
    pub fn linux(
        bytes: usize,
        kernel: &[u8],
        initrd: &[u8],
        cmdline: &str,
        disks: &[u64],
        overlay: usize,
        screen: Option<Screen>,
        network: bool,
    ) -> Result<Guest, &'static str> {
        svm::available()?;
        let mut ram = Ram::new(bytes)?;
        let entry = boot::load(ram.bytes(), kernel, initrd, cmdline, screen)?;
        let screen = screen.and_then(|s| Some((s.base(bytes)?, s.bytes())));
        let pci = Bus::new(disks, overlay, network);
        acpi::write(ram.bytes(), &pci.interrupts())?;
        let mut control = Control::new(ram.root())?;
        control.long_mode(entry.cr3, entry.gdt);
        control.set_instruction(entry.rip);
        control.set_rsp_full(entry.rsp);
        let registers = Registers { rsi: entry.rsi, ..Registers::default() };
        Ok(Guest { screen, ..Guest::assemble(control, registers, ram, pci) })
    }

    /// The machine around a prepared processor and memory.
    fn assemble(control: Control, registers: Registers, ram: Ram, pci: Bus) -> Guest {
        Guest {
            control,
            registers,
            ram,
            irqs: Irqs::new(),
            pit: Pit::default(),
            uart: Uart::default(),
            keys: I8042::default(),
            screen: None,
            shown: 0,
            pci,
            cmos_index: 0,
            firmware: None,
            output: Vec::new(),
            started: rdtsc(),
        }
    }

    pub fn memory(&mut self) -> usize {
        self.ram.bytes().len()
    }

    /// PIT ticks since the start.
    fn now(&self) -> u64 {
        let elapsed = rdtsc().saturating_sub(self.started);
        (u128::from(elapsed) * u128::from(pit::HZ) / u128::from(tsc_per_second().max(1))) as u64
    }

    /// Ticks of the local APIC's timer since the start.
    fn apic_now(&self) -> u64 {
        let elapsed = rdtsc().saturating_sub(self.started);
        (u128::from(elapsed) * u128::from(apic::HZ) / u128::from(tsc_per_second().max(1))) as u64
    }

    /// Runs the guest until it ends; why it did.
    pub fn run(&mut self, console: &mut dyn Console, backing: &mut dyn Backing, link: &mut dyn Link) -> String {
        let end = loop {
            if console.stop() {
                break String::from("stopped by the user");
            }
            self.devices(console, backing, link);
            self.interrupt();
            let code = self.control.run_raw(&mut self.registers);
            self.control.redeliver();
            // CR8 writes of the guest change the task priority without an exit
            let class = self.control.task_class();
            if class != self.irqs.apic.tpr >> 4 {
                self.irqs.apic.tpr = class << 4;
            }
            if let Err(reason) = self.exit(code, console, backing, link) {
                break reason;
            }
        };
        self.flush(console);
        end
    }

    fn flush(&mut self, console: &mut dyn Console) {
        if !self.output.is_empty() {
            console.output(&self.output);
            self.output.clear();
        }
    }

    /// Brings the interrupt lines up to date.
    fn devices(&mut self, console: &mut dyn Console, backing: &mut dyn Backing, link: &mut dyn Link) {
        if !self.pci.is_empty() {
            let irqs = &mut self.irqs;
            self.pci.serve(self.ram.bytes(), backing, link, |line, level| irqs.set(line, level));
        }
        while self.uart.room() {
            let Some(byte) = console.input() else { break };
            self.uart.receive(byte);
        }
        while let Some(report) = console.report() {
            self.keys.report(report);
        }
        self.key_interrupts();
        if let Some((at, length)) = self.screen
            && rdtsc().wrapping_sub(self.shown) > tsc_per_second() / 30
        {
            self.shown = rdtsc();
            if let Some(bytes) = self.ram.bytes().get(at..at + length) {
                console.picture(bytes);
            }
        }
        if self.pit.expired(self.now()) {
            self.irqs.pulse(0);
        }
        self.irqs.apic.tick(self.apic_now());
        self.irqs.set(4, self.uart.interrupting());
    }

    /// Raises or lowers the interrupts of keyboard and mouse.
    fn key_interrupts(&mut self) {
        let (keyboard, mouse) = self.keys.interrupts();
        self.irqs.set(1, keyboard);
        self.irqs.set(12, mouse);
    }

    /// Delivers the next interrupt, or asks to be told when the guest can take it.
    fn interrupt(&mut self) {
        if !self.irqs.pending() {
            if let Some(class) = self.irqs.apic.held_class() {
                self.control.want_window_above_task(class);
            }
            return;
        }
        if self.control.ready()
            && let Some(vector) = self.irqs.take()
        {
            self.control.inject(vector);
        }
        if self.irqs.pending() {
            self.control.want_window();
        }
    }

    fn exit(
        &mut self,
        code: u64,
        console: &mut dyn Console,
        backing: &mut dyn Backing,
        link: &mut dyn Link,
    ) -> Result<(), String> {
        match code {
            // a host interrupt; the window for an interrupt is open
            0x60..=0x62 => self.flush(console), // INTR, NMI, SMI
            0x64 => self.control.close_window(),
            0x72 => self.cpuid(),
            0x7C => self.msr(),
            0x78 => self.halt(console, backing, link)?,
            // INVD and WBINVD would act on the host's caches
            0x76 => self.control.advance(2),
            0x89 => self.control.advance(2),
            0x7B => self.port(console)?,
            // RDPMC, INVLPGA, the virtualisation instructions, RDTSCP, ICEBP, MONITOR, MWAIT, RDPRU: the guest's
            // processor does not have them
            0x6F | 0x7A | 0x80..=0x88 | 0x8A..=0x8C | 0x8E => self.control.inject_exception(6, None),
            0x7F => return Err("the guest reset the processor".into()),
            0x8D => self.xsetbv(),
            0x400 => self.memory_fault()?,
            code => return Err(format!("unsupported exit {code:#x} at {:#x}", self.control.rip_full())),
        }
        Ok(())
    }

    fn halt(
        &mut self,
        console: &mut dyn Console,
        backing: &mut dyn Backing,
        link: &mut dyn Link,
    ) -> Result<(), String> {
        if !self.control.interrupt_flag() {
            return Err("the guest halted for good".into());
        }
        self.flush(console);
        loop {
            self.devices(console, backing, link);
            if self.irqs.pending() {
                break;
            }
            if console.stop() {
                return Ok(()); // seen again by the run loop
            }
            let timer = self.pit.until_next(self.now()).unwrap_or(pit::HZ);
            let timer = timer.saturating_mul(1_000_000) / pit::HZ;
            let local = self.irqs.apic.until_next(self.apic_now()).unwrap_or(apic::HZ);
            console.idle(timer.min(local.saturating_mul(1_000_000) / apic::HZ));
        }
        self.control.advance(1);
        Ok(())
    }
}
