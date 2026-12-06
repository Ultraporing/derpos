//! The interactive shell. Input comes from PS/2 or COM1 as CP437 bytes.

use crate::console::{self, BLACK, LIGHT_GREEN, LIGHT_GREY};
use crate::{acpi, cache, cpu, crypto, efi, gui, keyboard, mem, print, println, serial, task, text, usb};
use crate::sync::Mutex;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};
use crate::files::Files;
use alloc::string::String;
use alloc::vec::Vec;

fn read_char() -> u8 {
    loop {
        if let Some(c) = keyboard::get().or_else(usb::get_char).or_else(serial::get) {
            return c;
        }
        task::sleep(1);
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

/// Runs threads that share the heap and a counter, and reports where they ran.
fn threadtest() {
    const THREADS: usize = 16;
    const ROUNDS: usize = 2000;
    let counter = Arc::new(Mutex::new(0usize));
    let cpus_used = Arc::new(AtomicU64::new(0));
    let broken = Arc::new(AtomicU64::new(0));
    let started = cpu::ticks();
    let handles: Vec<task::Handle> = (0..THREADS)
        .map(|n| {
            let (counter, cpus_used, broken) = (counter.clone(), cpus_used.clone(), broken.clone());
            task::spawn(move || {
                for round in 0..ROUNDS {
                    let data = alloc::vec![(n + round) as u8; 512 + round % 3000];
                    if crypto::sha256::sha256(&data) != crypto::sha256::sha256(&data.clone()) {
                        broken.fetch_add(1, Ordering::Relaxed);
                    }
                    *counter.lock() += 1;
                    cpus_used.fetch_or(1 << task::current_cpu(), Ordering::Relaxed);
                    if round % 500 == 0 {
                        task::sleep(1);
                    }
                }
            })
        })
        .collect();
    handles.iter().for_each(task::Handle::join);
    let total = *counter.lock();
    let ok = total == THREADS * ROUNDS && broken.load(Ordering::Relaxed) == 0;
    println!(
        "threadtest: {} ({total} steps, {} CPU(s) used, {} ticks)",
        if ok { "OK" } else { "FAILED" },
        cpus_used.load(Ordering::Relaxed).count_ones(),
        cpu::ticks() - started
    );
}

const HELP: &str = "help      this text
gui       graphical desktop (Esc returns)
clear     clear the screen
echo ..   print text
mem       memory usage
memtest   test the kernel heap
cpus      running CPU cores
threadtest  run threads on all cores
uptime    time since boot
int3      test the breakpoint handler
crash     trigger an invalid opcode (halts)
reboot    restart the machine
shutdown  power off
secureboot  UEFI Secure Boot state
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
            let (hits, misses) = (cache::HITS.load(Ordering::Relaxed), cache::MISSES.load(Ordering::Relaxed));
            println!("disk cache: {hits} hits, {misses} misses");
        }
        "memtest" => println!("memtest: {}", if memtest() { "OK" } else { "FAILED" }),
        "cpus" => {
            for (n, (id, switches)) in task::cpus().iter().enumerate() {
                println!("CPU {n}: APIC id {id}, {switches} context switches");
            }
        }
        "threadtest" => threadtest(),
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
        "secureboot" => println!("Secure Boot: {}", crate::secureboot::state()),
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
