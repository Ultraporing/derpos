//! `guest [-m MiB] [-t seconds] [-c "arguments"] <kernel> [initrd]`: boots a 64-bit Linux kernel in a virtual machine
//! (docs/guest.md). The guest gets memory and a serial console, nothing else; the files are only read.

use crate::files::Files;
use crate::input::{self, Event, Mods};
use crate::vm::guest::{Console, Guest, HUGE};
use crate::{console, cpu, mem, println, script, task};
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

const USAGE: &str = "usage: guest [-m MiB] [-t seconds] [-c \"kernel arguments\"] <bzImage> [initrd]";
/// Typed bytes that wait for the guest.
const TYPED_ROOM: usize = 4096;
/// Memory without `-m`: half of what is free, within these.
const DEFAULT_MIB: core::ops::RangeInclusive<usize> = 128..=2048;

/// Removes terminal control sequences: the guest must not drive the host's console.
#[derive(Default)]
struct Filter {
    /// 0: text, 1: after ESC, 2: in a CSI sequence, 3: in an operating system command.
    state: u8,
    /// Cells the guest printed on the current line: a backspace erases no more than these, never the host's text.
    column: usize,
}

impl Filter {
    fn byte(&mut self, b: u8, text: &mut String) -> bool {
        match (self.state, b) {
            (0, 0x1B) => self.state = 1,
            (0, b'\n') => {
                self.column = 0;
                text.push('\n');
            }
            (0, b'\t') => {
                self.column += 4;
                text.push_str("    ");
            }
            (0, 8) if self.column > 0 => {
                self.column -= 1;
                return true; // backspace
            }
            (0, 32..=126) => {
                self.column += 1;
                text.push(b as char);
            }
            (0, 0x80..) => {
                self.column += 1;
                text.push('?');
            }
            (1, b'[') => self.state = 2,
            (1, b']') => self.state = 3,
            (1, _) => self.state = 0,
            (2, 0x40..=0x7E) => self.state = 0,
            (3, 7 | 0x1B) => self.state = 0,
            _ => {}
        }
        false
    }
}

struct Terminal {
    filter: Filter,
    typed: VecDeque<u8>,
    stopped: bool,
    /// When the keys were looked at last (TSC).
    looked: u64,
    deadline: Option<cpu::Deadline>,
}

impl Terminal {
    fn read_keys(&mut self) {
        while self.typed.len() < TYPED_ROOM {
            let Some(c) = input::script::next() else { break };
            self.typed.extend(input::encode::bytes(c));
        }
        // every event is taken, so that Ctrl+] is seen even when the guest reads nothing; what has no room is dropped
        while let Some(event) = input::next_event(input::console_target()) {
            let Event::Key(key) = event else { continue };
            // Ctrl+] leaves the guest, as in virsh and telnet
            if key.typed() == Some('\x1d') || key.chord(Mods::CTRL, 0x1B, 0x30) {
                self.stopped = true;
            } else if let Some(c) = key.typed()
                && self.typed.len() < TYPED_ROOM
            {
                self.typed.extend(input::encode::bytes(c));
            }
        }
    }
}

impl Console for Terminal {
    fn output(&mut self, bytes: &[u8]) {
        let mut text = String::new();
        for &b in bytes {
            if self.filter.byte(b, &mut text) {
                console::print_str(&core::mem::take(&mut text));
                console::erase(1);
            }
        }
        console::print_str(&text);
    }

    fn input(&mut self) -> Option<u8> {
        self.typed.pop_front()
    }

    fn stop(&mut self) -> bool {
        // called before every entry of the guest: look at the keys every 5 ms
        let now = cpu::rdtsc();
        if now.wrapping_sub(self.looked) > cpu::tsc_per_second() / 200 {
            self.looked = now;
            self.read_keys();
        }
        self.stopped || script::interrupted() || self.deadline.as_ref().is_some_and(|d| d.expired())
    }

    fn idle(&mut self, microseconds: u64) {
        // short enough that a key is seen soon
        task::sleep_us(microseconds.clamp(50, 10_000));
    }
}

fn load(files: &mut Files, path: &str) -> Option<Vec<u8>> {
    match files.read(path) {
        Ok(data) => Some(data),
        Err(e) => {
            println!("guest: {path}: {e}");
            None
        }
    }
}

pub fn guest(args: &str, files: &mut Files) {
    if !run(args, files) {
        script::fail();
    }
}

fn run(args: &str, files: &mut Files) -> bool {
    let mut words = crate::pipe::words(args).into_iter();
    let (mut mib, mut seconds, mut extra, mut paths) = (None, None, String::new(), Vec::new());
    while let Some(word) = words.next() {
        let ok = match word.as_str() {
            "-m" => {
                mib = words.next().and_then(|n| n.parse::<usize>().ok()).filter(|&n| n <= 3072);
                mib.is_some()
            }
            "-t" => {
                seconds = words.next().and_then(|n| n.parse::<u64>().ok()).filter(|&n| n <= 1 << 20);
                seconds.is_some()
            }
            "-c" => words.next().map(|text| extra = text).is_some(),
            _ => {
                paths.push(word);
                true
            }
        };
        if !ok {
            println!("{USAGE}");
            return false;
        }
    }
    let (Some(kernel), true) = (paths.first(), paths.len() <= 2) else {
        println!("{USAGE}");
        return false;
    };
    if let Err(e) = crate::vm::available() {
        println!("guest: {e}");
        return false;
    }
    let Some(image) = load(files, kernel) else { return false };
    let disk = match paths.get(1) {
        Some(path) => match load(files, path) {
            Some(data) => data,
            None => return false,
        },
        None => Vec::new(),
    };
    let free = mem::spare() >> 20;
    let mib = mib.unwrap_or((free / 2).clamp(*DEFAULT_MIB.start(), *DEFAULT_MIB.end()));
    let bytes = (mib << 20) / HUGE * HUGE;
    if bytes + (32 << 20) > mem::spare() {
        println!("guest: not enough free memory for {mib} MiB");
        return false;
    }
    // no APIC, no PCI: the two interrupt controllers and the timer are all there is. The timer's rate is told, as it
    // cannot be measured well from inside.
    let cmdline = alloc::format!(
        "console=ttyS0 reboot=k panic=-1 nolapic noapic pci=off tsc=reliable tsc_early_khz={} {extra}",
        cpu::tsc_per_second() / 1000
    );
    let mut machine = match Guest::linux(bytes, &image, &disk, cmdline.trim_end()) {
        Ok(machine) => machine,
        Err(e) => {
            println!("guest: {e}");
            return false;
        }
    };
    drop((image, disk));
    println!("guest: starting with {} MiB; Ctrl+] stops it", machine.memory() >> 20);
    let mut terminal = Terminal {
        filter: Filter::default(),
        typed: VecDeque::new(),
        stopped: false,
        looked: 0,
        deadline: seconds.map(|s| cpu::Deadline::after_ms(s * 1000)),
    };
    let end = machine.run(&mut terminal);
    println!("\nguest: {end}");
    true
}
