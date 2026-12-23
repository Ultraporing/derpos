//! A 64-bit guest that boots Linux (docs/guest.md): one virtual processor, nested paging, a serial console, the two
//! PC interrupt controllers, the timer and virtio disks on a PCI bus. No network, no device of the host, and no disk
//! is ever written. The guest is hostile: every exit is handled here or the guest is stopped.

mod boot;
mod cmos;
mod cpu;
pub mod find;
mod i8042;
mod nat;
mod netdev;
mod overlay;
mod pci;
mod pic;
mod pit;
mod queue;
mod ram;
mod screen;
mod uart;
mod virtio;

use super::svm::{self, Control, Registers};
use crate::cpu::{rdtsc, tsc_per_second};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use i8042::I8042;
use pci::Bus;
use pic::Pic;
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
    pic: Pic,
    pit: Pit,
    uart: Uart,
    keys: I8042,
    /// Levels of the lines 1 and 12 as the controller saw them last.
    key_lines: (bool, bool),
    /// The frame buffer: where it is in `ram` and how long, and when it was shown last (TSC).
    screen: Option<(usize, usize)>,
    shown: u64,
    pci: Bus,
    serial_line: bool,
    cmos_index: u8,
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
        let mut control = Control::new(ram.root())?;
        control.long_mode(entry.cr3, entry.gdt);
        control.set_instruction(entry.rip);
        control.set_rsp_full(entry.rsp);
        let registers = Registers { rsi: entry.rsi, ..Registers::default() };
        Ok(Guest {
            control,
            registers,
            ram,
            pic: Pic::new(),
            pit: Pit::default(),
            uart: Uart::default(),
            keys: I8042::default(),
            key_lines: (false, false),
            screen,
            shown: 0,
            pci: Bus::new(disks, overlay, network),
            serial_line: false,
            cmos_index: 0,
            output: Vec::new(),
            started: rdtsc(),
        })
    }

    pub fn memory(&mut self) -> usize {
        self.ram.bytes().len()
    }

    /// PIT ticks since the start.
    fn now(&self) -> u64 {
        let elapsed = rdtsc().saturating_sub(self.started);
        (u128::from(elapsed) * u128::from(pit::HZ) / u128::from(tsc_per_second().max(1))) as u64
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
            let pic = &mut self.pic;
            self.pci.serve(
                self.ram.bytes(),
                backing,
                link,
                |line, level| {
                    if level { pic.raise(line) } else { pic.lower(line) }
                },
            );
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
            self.pic.raise(0);
        }
        let line = self.uart.interrupting();
        if line && !self.serial_line {
            self.pic.raise(4);
        } else if !line {
            self.pic.lower(4);
        }
        self.serial_line = line;
    }

    /// Raises or lowers the interrupts of keyboard and mouse.
    fn key_interrupts(&mut self) {
        let lines = self.keys.interrupts();
        for (line, level, was) in [(1, lines.0, self.key_lines.0), (12, lines.1, self.key_lines.1)] {
            if level && !was {
                self.pic.raise(line);
            } else if !level {
                self.pic.lower(line);
            }
        }
        self.key_lines = lines;
    }

    /// Delivers the next interrupt, or asks to be told when the guest can take it.
    fn interrupt(&mut self) {
        if !self.pic.pending() {
            return;
        }
        if self.control.ready()
            && let Some(vector) = self.pic.take()
        {
            self.control.inject(vector);
        }
        if self.pic.pending() {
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
            // RDPMC, INVLPGA, the virtualisation instructions, RDTSCP, ICEBP, MONITOR, MWAIT, XSETBV, RDPRU: the
            // guest's processor does not have them
            0x6F | 0x7A | 0x80..=0x88 | 0x8A..=0x8E => self.control.inject_exception(6, None),
            0x7F => return Err("the guest reset the processor".into()),
            0x400 => {
                let (error, address) = self.control.exit_info();
                let rip = self.control.rip_full();
                return Err(format!("the guest used memory it has not ({address:#x}, error {error:#x}, at {rip:#x})"));
            }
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
            if self.pic.pending() {
                break;
            }
            if console.stop() {
                return Ok(()); // seen again by the run loop
            }
            let next = self.pit.until_next(self.now()).unwrap_or(pit::HZ);
            console.idle(next.saturating_mul(1_000_000) / pit::HZ);
        }
        self.control.advance(1);
        Ok(())
    }

    fn port(&mut self, console: &mut dyn Console) -> Result<(), String> {
        let info = self.control.exit_info().0;
        let (port, bytes) = ((info >> 16) as u16, (info >> 4 & 7) as u8);
        if info & 0xC != 0 {
            return Err(format!("string access to port {port:#x} is not served"));
        }
        let now = self.now();
        if info & 1 != 0 {
            let value = match (port, bytes) {
                (0x20 | 0x21 | 0xA0 | 0xA1, 1) => self.pic.read(port).into(),
                (0x40..=0x43 | 0x61, 1) => self.pit.read(port, now).into(),
                (0x3F8..=0x3FF, 1) => self.uart.read(port).into(),
                (0x71, 1) => self.cmos().into(),
                (0x60, 1) => {
                    let byte = self.keys.data();
                    // the line falls with every byte, so that the next one raises it again
                    self.key_lines = (false, false);
                    self.pic.lower(1);
                    self.pic.lower(12);
                    byte.into()
                }
                (0x64, 1) => self.keys.status().into(),
                (0x4D0 | 0x4D1, 1) => 0, // the interrupt controllers: every line is edge triggered
                _ => self.pci.read(port, bytes).unwrap_or(u32::MAX), // else nothing there
            };
            self.control.set_accumulator(value, bytes);
        } else {
            let wide = self.control.eax();
            let value = wide as u8;
            match (port, bytes) {
                (0x20 | 0x21 | 0xA0 | 0xA1, 1) => self.pic.write(port, value),
                (0x40..=0x43 | 0x61, 1) => self.pit.write(port, value, now),
                (0x3F8..=0x3FF, 1) => {
                    if let Some(sent) = self.uart.write(port, value) {
                        self.output.push(sent);
                        if sent == b'\n' || self.output.len() >= 512 {
                            self.flush(console);
                        }
                    }
                }
                (0x70, 1) => self.cmos_index = value & 0x7F,
                // the keyboard controller's reset line: how Linux reboots
                (0x64, 1) if value == 0xFE => return Err("the guest rebooted".into()),
                (0x64, 1) => self.keys.control(value),
                (0x60, 1) => self.keys.write(value),
                _ => {
                    self.pci.write(port, bytes, wide);
                }
            }
        }
        let next = self.control.exit_info().1;
        self.control.set_instruction(next);
        Ok(())
    }
}
