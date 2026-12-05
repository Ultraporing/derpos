//! The interactive shell. Input comes from PS/2 or COM1 as CP437 bytes.

use crate::console::{self, BLACK, LIGHT_GREEN, LIGHT_GREY};
use crate::{acpi, cpu, crypto, efi, gui, keyboard, mem, print, println, serial, text, usb};
use crate::files::Files;
use alloc::string::String;
use alloc::vec::Vec;

fn read_char() -> u8 {
    loop {
        if let Some(c) = keyboard::get().or_else(usb::get_char).or_else(serial::get) {
            return c;
        }
        cpu::halt(); // woken at the latest by the next timer tick
    }
}

fn read_line() -> String {
    let mut line = String::new();
    loop {
        match read_char() {
            b'\r' | b'\n' => break,
            8 | 127 => {
                if line.pop().is_some() {
                    console::put(8);
                }
            }
            c if c >= 32 && line.len() < 200 => {
                line.push(text::from_cp437(c));
                console::put(c);
            }
            _ => {}
        }
    }
    console::put(b'\n');
    line
}

fn memtest() -> bool {
    let before = mem::stats().0;
    {
        let a: Vec<u8> = alloc::vec![1; 100];
        let b: Vec<u8> = alloc::vec![2; 5_000_000];
        if a[99] != 1 || b[4_999_999] != 2 || a.as_ptr() == b.as_ptr() {
            return false;
        }
    }
    mem::stats().0 == before
}

fn selftest() {
    let results = crypto::selftest::run();
    for (name, _) in results.iter().filter(|(_, passed)| !passed) {
        println!("FAILED: {name}");
    }
    let passed = results.iter().filter(|(_, passed)| *passed).count();
    println!("selftest: {passed} of {} passed", results.len());
}

const HELP: &str = "help      this text
gui       graphical desktop (Esc returns)
clear     clear the screen
echo ..   print text
mem       memory usage
memtest   test the kernel heap
uptime    time since boot
int3      test the breakpoint handler
crash     trigger an invalid opcode (halts)
reboot    restart the machine
shutdown  power off
acpi      ACPI tables, processors, IOAPIC
poweroff-acpi  power off through ACPI, bypassing UEFI
lspci     PCI devices
lsusb     USB devices
lsblk     disks and partitions
mount <v> [-w]  mount a volume (read-only unless -w), umount
mkfs <v> [--force]  format a partition as DerpFS (native, crash-safe)
ls cd pwd cat sum cp mkdir rm, write <file> <text>
crc32 sha256 sha512 <file>
selftest  check checksum and compression code";

pub fn execute(line: &str, runtime: &efi::RuntimeServices, files: &mut Files) {
    let (command, args) = line.trim_start().split_once(' ').unwrap_or((line.trim(), ""));
    match command {
        "" => {}
        "gui" => gui::run(runtime, files),
        "selftest" => selftest(),
        "lsusb" => usb::list(),
        "help" => println!("{HELP}"),
        "clear" => console::CONSOLE.lock().clear(),
        "echo" => println!("{args}"),
        "mem" => {
            let (free, total) = mem::stats();
            println!("{} MiB free of {} MiB", free >> 20, total >> 20);
        }
        "memtest" => println!("memtest: {}", if memtest() { "OK" } else { "FAILED" }),
        "uptime" => println!("{} s ({} ticks)", cpu::ticks() / cpu::TIMER_HZ, cpu::ticks()),
        "int3" => {
            unsafe { core::arch::asm!("int3") }
            println!("returned from breakpoint");
        }
        "crash" => unsafe { core::arch::asm!("ud2") },
        // The ACPI calls are only reached if the firmware returns.
        "reboot" => {
            (runtime.reset_system)(efi::RESET_COLD, 0, 0, core::ptr::null());
            println!("reboot failed: {}", acpi::reset());
        }
        "shutdown" => {
            (runtime.reset_system)(efi::RESET_SHUTDOWN, 0, 0, core::ptr::null());
            println!("shutdown failed: {}", acpi::power_off());
        }
        "acpi" => acpi::print_info(),
        "poweroff-acpi" => println!("poweroff-acpi failed: {}", acpi::power_off()),
        _ => files.execute(command, args),
    }
}

pub fn run(runtime: &efi::RuntimeServices) -> ! {
    let mut files = Files::new();
    loop {
        console::set_color(LIGHT_GREEN, BLACK);
        print!("derp> ");
        console::set_color(LIGHT_GREY, BLACK);
        let line = read_line();
        execute(&line, runtime, &mut files);
    }
}
