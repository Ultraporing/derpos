//! `guest [-m MiB] [-p processors] [-t seconds] [-c "arguments"] [-d disk] [-o system | <kernel> [initrd] |
//! -f <firmware>]`: boots a 64-bit Linux kernel, or the installed Linux from its volume, in a virtual machine
//! (docs/guest.md). The guest gets memory, a serial console and copy-on-write disks; the disks, volumes and files are
//! only read.

mod disks;
mod network;
pub(super) use network::Network;
mod window;

use crate::files::Files;
use crate::input::{self, Event, Mods};
use crate::vm::guest::{Console, Frame, Guest, HUGE, LINES, PROCESSORS_MAX, Report, Screen};
use crate::{console, cpu, mem, println, script};
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use disks::{Disks, Source};
use window::Window;

const USAGE: &str = "usage: guest [-m MiB] [-p 1-8] [-t seconds] [-c \"kernel arguments\"] [-d disk|volume|image]... \
                     [-g | -G WxH] [-n] [-o system | <bzImage> [initrd] | -f <firmware>]";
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
    window: Option<Window>,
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
            if let Some(window) = &mut self.window {
                window.read();
                self.stopped |= window.closed;
            }
        }
        self.stopped || script::interrupted() || self.deadline.as_ref().is_some_and(|d| d.expired())
    }

    fn rebooted(&mut self) {
        // an escape sequence the guest left open must not swallow what follows
        self.filter = Filter::default();
        self.typed.clear();
        if let Some(window) = &mut self.window {
            window.forget();
        }
    }

    fn report(&mut self) -> Option<Report> {
        self.window.as_mut()?.report()
    }

    fn picture(&mut self, bytes: &[u8], frame: Frame) {
        if let Some(window) = &mut self.window {
            window.show(bytes, frame);
        }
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

#[derive(Default)]
struct Options {
    mib: Option<usize>,
    processors: Option<usize>,
    seconds: Option<u64>,
    extra: String,
    /// Disks besides those of the installed system.
    disks: Vec<String>,
    system: Option<String>,
    paths: Vec<String>,
    screen: Option<Screen>,
    network: bool,
    /// A firmware image to start instead of a kernel.
    firmware: Option<String>,
}

fn parse(args: &str) -> Option<Options> {
    let mut words = crate::pipe::words(args).into_iter();
    let mut o = Options::default();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-m" => o.mib = Some(words.next().and_then(|n| n.parse().ok()).filter(|&n| n <= 3072)?),
            "-p" => {
                o.processors =
                    Some(words.next().and_then(|n| n.parse().ok()).filter(|n| (1..=PROCESSORS_MAX).contains(n))?)
            }
            "-t" => o.seconds = Some(words.next().and_then(|n| n.parse().ok()).filter(|&n| n <= 1 << 20)?),
            "-c" => o.extra = words.next()?,
            "-d" => o.disks.push(words.next()?),
            "-o" => o.system = Some(words.next()?),
            "-g" => o.screen = Some(o.screen.unwrap_or(window::DEFAULT)),
            "-n" => o.network = true,
            "-f" => o.firmware = Some(words.next()?),
            "-G" => o.screen = Some(window::size(&words.next()?)?),
            _ => o.paths.push(word),
        }
    }
    let both = o.system.is_some() && !o.paths.is_empty();
    // firmware boots from its disks
    let other = o.system.is_some() || !o.paths.is_empty() || !o.extra.is_empty();
    let mixed = o.firmware.is_some() && other;
    (o.paths.len() <= 2 && o.disks.len() <= LINES.len() && !both && !mixed).then_some(o)
}

/// What boots: a kernel with its RAM disk, the disks and the arguments the installed system needs.
struct Boot {
    kernel: Vec<u8>,
    initrd: Vec<u8>,
    disks: Vec<Source>,
    arguments: String,
}

/// The files named, or those of the installed Linux.
fn prepare(o: &Options, files: &mut Files) -> Option<Boot> {
    let mut boot = match o.paths.first() {
        // the firmware image takes the kernel's place
        _ if o.firmware.is_some() => {
            let kernel = load(files, o.firmware.as_deref()?)?;
            Boot { kernel, initrd: Vec::new(), disks: Vec::new(), arguments: String::new() }
        }
        Some(kernel) => {
            let kernel = load(files, kernel)?;
            let initrd = match o.paths.get(1) {
                Some(path) => load(files, path)?,
                None => Vec::new(),
            };
            Boot { kernel, initrd, disks: Vec::new(), arguments: String::new() }
        }
        None => {
            let found = match files.guest_system(o.system.as_deref()) {
                Ok(found) => found,
                Err(e) => {
                    println!("guest: {e}");
                    return None;
                }
            };
            let flags = found.flags.unwrap_or_default();
            // `modules` is read by Alpine's initial RAM disk, the others ignore it
            let arguments = alloc::format!("root=/dev/vda rw modules=ext4,simpledrm {flags}");
            let disks = found.disks.into_iter().map(Source::Volume).collect();
            Boot { kernel: found.kernel, initrd: found.initrd, disks, arguments }
        }
    };
    for name in &o.disks {
        match Source::open(files, name) {
            Ok(source) if boot.disks.len() < LINES.len() => boot.disks.push(source),
            Ok(_) => println!("guest: {name}: too many disks"),
            Err(e) => {
                println!("guest: {name}: {e}");
                return None;
            }
        }
    }
    Some(boot)
}

fn run(args: &str, files: &mut Files) -> bool {
    let Some(o) = parse(args) else {
        println!("{USAGE}");
        return false;
    };
    if let Err(e) = crate::vm::available() {
        println!("guest: {e}");
        return false;
    }
    let Some(boot) = prepare(&o, files) else { return false };
    let free = mem::spare() >> 20;
    let mib = o.mib.unwrap_or((free / 2).clamp(*DEFAULT_MIB.start(), *DEFAULT_MIB.end()));
    let bytes = (mib << 20) / HUGE * HUGE;
    if bytes + (32 << 20) > mem::spare() {
        println!("guest: not enough free memory for {mib} MiB");
        return false;
    }
    // what the guest writes to its disks stays in the other half of what is left
    let overlay = ((mem::spare() - bytes - (32 << 20)) / 2).min(1 << 30);
    // PCI only if it has devices. The rate of the time stamp counter is told, as it cannot be measured well from inside,
    // and the timer is not tried out: a busy guest gets its ticks only as often as the host interrupts it.
    let cmdline = alloc::format!(
        "{}console=ttyS0 reboot=k panic=-1 pci={} tsc=reliable no_timer_check tsc_early_khz={} {} {}",
        // the screen first: the last console named is the one of /dev/console, which stays the serial one
        if o.screen.is_some() { "console=tty0 " } else { "" },
        if boot.disks.is_empty() && !o.network { "off" } else { "conf1" },
        cpu::tsc_per_second() / 1000,
        boot.arguments,
        o.extra
    );
    let sizes: Vec<u64> = boot.disks.iter().map(Source::sectors).collect();
    let cpus = o.processors.unwrap_or(1);
    let started = if o.firmware.is_some() {
        Guest::firmware(bytes, &boot.kernel, &sizes, overlay, o.network, o.screen.is_some(), cpus)
    } else {
        let cmdline = cmdline.trim_end();
        Guest::linux(bytes, &boot.kernel, &boot.initrd, cmdline, &sizes, overlay, o.screen, o.network, cpus)
    };
    let mut machine = match started {
        Ok(machine) => machine,
        Err(e) => {
            println!("guest: {e}");
            return false;
        }
    };
    let window = match o.screen.map(Window::open).transpose() {
        Ok(window) => window,
        Err(e) => {
            println!("guest: {e}");
            return false;
        }
    };
    let mut network = match Network::open(o.network, false) {
        Ok(network) => network,
        Err(e) => {
            println!("guest: {e}");
            return false;
        }
    };
    let mut disks = Disks::new(files, boot.disks);
    drop((boot.kernel, boot.initrd));
    if !sizes.is_empty() {
        let n = sizes.len();
        println!("guest: {n} disk(s), never written: changes stay in memory (at most {} MiB)", overlay >> 20);
    }
    println!("guest: starting with {} MiB and {cpus} processor(s); Ctrl+] stops it", machine.memory() >> 20);
    let mut terminal = Terminal {
        filter: Filter::default(),
        typed: VecDeque::new(),
        stopped: false,
        looked: 0,
        deadline: o.seconds.map(|s| cpu::Deadline::after_ms(s * 1000)),
        window,
    };
    let end = machine.run(&mut terminal, &mut disks, &mut network);
    println!("\nguest: {end}");
    true
}
