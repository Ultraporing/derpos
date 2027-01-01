//! The interactive shell. Input comes from a keyboard or COM1.

use crate::console;
use crate::files::Files;
use crate::{acpi, cache, cpu, efi, gui, hda, input, mem, net, println, process, script, shellcmd, task, usb, vars};
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

mod candidates;
mod complete;
pub mod deskterm;
mod help;
mod limits;
mod line;

/// Asks `question`; only the person at the machine can answer (`line::read_answer`).
pub(crate) fn ask(question: &str) -> Option<alloc::string::String> {
    // before the question is on the screen: what is there now was typed without having seen it
    crate::input::flush(crate::input::console_target());
    crate::print!("{question}");
    line::read_answer()
}
mod linux;
mod linuxjobs;
mod mux;
mod native;
mod netcmd;
mod program;
mod selftests;
mod tmpfs;
mod vt;
pub use candidates::{COMMANDS, UNLISTED};
use help::HELP;
pub use line::{forget_history, prompt};
pub use mux::{end_mine as end_mux, hook as mux_hook, in_pane as in_mux_pane};
use netcmd::{fetch, http, ping, two_connections};
use program::run_program;
pub use program::serve_background;
use selftests::{memtest, selftest, threadtest};
pub use vt::switch_console;

pub fn execute(line: &str, runtime: &efi::RuntimeServices, files: &mut Files) {
    let expanded;
    if let Some(result) = vars::arithmetic_line(line) {
        // `$(( X = 5 ))` alone: nothing is run
        crate::script::set_status(result.is_err() as i32);
        if let Err(error) = result {
            println!("{error}");
        }
        return;
    }
    let line = if line.contains('$') {
        let done = match vars::has_command(line) {
            true => script::expand_typed(line, runtime, files),
            false => vars::expand_checked(line),
        };
        match done {
            Ok(text) => expanded = text,
            Err(error) => {
                // a bad $(( )) or $( ): the line does not run, `$?` says it failed (no text: it was told already)
                if !error.is_empty() {
                    println!("{error}");
                }
                crate::script::set_status(1);
                return;
            }
        }
        expanded.as_str()
    } else {
        line
    };
    execute_expanded(line, runtime, files);
    // a wipe started inside the line (the desktop's login screen) is finished before the next prompt
    crate::session::duress::finish(files);
}

/// The dispatcher for a line whose `$` variables are already replaced (scripts expand a line themselves).
/// Every command, typed or from a script, goes through here.
pub fn execute_expanded(line: &str, runtime: &efi::RuntimeServices, files: &mut Files) {
    run_line(line, None, runtime, files);
}

/// Like `execute_expanded`, with `input` as what the first command of the line reads (a here-document or here-string
/// of a script): that command must be a filter (`cat`, `grep`, `sort`, ...), as after a pipe.
pub fn execute_with_input(line: &str, input: &str, runtime: &efi::RuntimeServices, files: &mut Files) {
    run_line(line, Some(input), runtime, files);
}

fn run_line(line: &str, given: Option<&str>, runtime: &efi::RuntimeServices, files: &mut Files) {
    // a duress wipe that is not finished yet comes first, and the line (of a script) does not run
    if crate::session::duress::finish(files) {
        return;
    }
    let segments = crate::pipe::split_pipeline(line);
    if !crate::session::policy::allow_line(&segments) {
        return; // the DerpOS login: nothing of the line runs without the right (docs/security.md)
    }
    let last_has_redirect = crate::pipe::split_redirect(segments[segments.len() - 1]).1.is_some();
    let first = segments[0].trim_start().split(' ').next().unwrap_or("");
    if given.is_none()
        && segments.len() == 1
        && !last_has_redirect
        && !matches!(first, "grep" | "sort" | "uniq" | "rev")
    {
        return execute_one(line, runtime, files);
    }
    let mut input = String::from(given.unwrap_or_default());
    for (n, segment) in segments.iter().enumerate() {
        let (command_line, redirect) =
            if n + 1 == segments.len() { crate::pipe::split_redirect(segment) } else { (*segment, None) };
        let command_line = command_line.trim();
        let (command, args) = command_line.split_once(' ').unwrap_or((command_line, ""));
        let (collect, mut tee) = (n + 1 < segments.len() || redirect.is_some() || command == "tee", None);
        // `less` and `more` at the end of a pipeline show what came in (a screen of their own: no redirect after them)
        let pager = (n > 0 || given.is_some())
            && n + 1 == segments.len()
            && redirect.is_none()
            && matches!(command, "less" | "more");
        if (n > 0 || given.is_some()) && !pager && !crate::pipe::is_filter(command) {
            println!(
                "{command}: cannot read from a pipe (use grep, sort, uniq, wc, head, tail, cat, rev, tee, less, more)"
            );
            return;
        }
        if collect && !pager && matches!(command, "edit" | "less" | "more") {
            println!("{command}: needs the screen, its output cannot go into a pipe or a file");
            return;
        }
        if pager {
            if !crate::pipe::words(args).is_empty() {
                println!("{command}: after a pipe it takes no file name");
                return;
            }
            shellcmd::page_text(command, "(input)", &input, "");
            return;
        }
        if collect {
            console::redirect_start();
        }
        let mut output = String::new();
        if n == 0 && given.is_none() && !matches!(command, "grep" | "sort" | "uniq" | "rev") {
            execute_one(command_line, runtime, files);
        } else {
            let mut read = |name: &str| files.read(name).map(|d| console::text_from_bytes(&d));
            match crate::pipe::filter(command, args, &input, &mut read, &mut tee) {
                Ok(text) => crate::highlight::out::print_filtered(command, args, &text, collect),
                Err(e) => println!("{command}: {e}"),
            }
        }
        if collect {
            output = console::redirect_end();
        }
        if let Some(name) = tee {
            if let Err(e) = files.write(&name, &console::text_to_bytes(&output)) {
                println!("tee: {e}");
            }
        }
        match redirect {
            Some((append, file)) if !file.is_empty() => {
                let mut data = if append { files.read(file).unwrap_or_default() } else { Vec::new() };
                data.extend_from_slice(&console::text_to_bytes(&output));
                match files.write(file, &data) {
                    Ok(()) => {}
                    Err(e) => println!("redirect: {e}"),
                }
            }
            Some(_) => println!("redirect: a file name is missing"),
            None => {}
        }
        input = output;
    }
}

fn execute_one(line: &str, runtime: &efi::RuntimeServices, files: &mut Files) {
    let (command, args) = line.trim_start().split_once(' ').unwrap_or((line.trim(), ""));
    script::set_status(0); // a command that fails marks itself with script::fail()
    if shellcmd::run(command, args, runtime, files) {
        return;
    }
    if vt::command(command, args) {
        return;
    }
    match command {
        "" => {}
        "gui" if !vt::may_start_desktop() => {}
        "gui" => {
            gui::set_trace(args.trim() == "trace");
            gui::run(runtime, files)
        }
        "selftest" => selftest(),
        "limits" => limits::command(args),
        "set" => vars::set_variable(args),
        "ps" | "jobs" => {
            let list = process::job_list();
            if list.is_empty() {
                println!("no programs in the background (run <file> &)");
            }
            list.iter().for_each(|l| println!("{l}"));
        }
        "kill" => match args.trim().trim_start_matches('%').parse::<u32>() {
            Ok(id) => match process::kill_job(id) {
                Ok(()) => println!("[{id}] asked to end"),
                Err(e) => {
                    println!("kill: {e}");
                    script::fail();
                }
            },
            Err(_) => {
                println!("usage: kill <number from ps>");
                script::fail();
            }
        },
        "unset" => {
            let name = args.trim();
            vars::unset(name);
        }
        "lsusb" => usb::list(),
        "input" => input::report(),
        "help" => println!("{HELP}"),
        "clear" => console::clear(),
        "echo" => println!("{}", crate::pipe::words(args).join(" ")),
        "mem" => {
            let (free, total) = mem::stats();
            println!("{} MiB free of {} MiB", free >> 20, total >> 20);
            let (hits, misses) = (cache::HITS.load(Ordering::Relaxed), cache::MISSES.load(Ordering::Relaxed));
            println!("disk cache: {hits} hits, {misses} misses");
        }
        "memtest" => println!("memtest: {}", if memtest() { "OK" } else { "FAILED" }),
        "memmap" => {
            for line in mem::map_lines() {
                println!("{line}");
            }
        }
        "bench" => crate::bench::run(args, runtime, files),
        "security" => {
            let (wp, nx, smep, umip, smap) = cpu::hardening();
            let word = |on: bool| if on { "on" } else { "OFF" };
            println!("kernel write protect (CR0.WP): {}", word(wp));
            println!("no-execute pages (EFER.NXE):   {}", word(nx));
            println!("SMEP (no kernel code from user pages): {}", if smep { "on" } else { "not offered by this CPU" });
            let kernel = crate::paging::lower_half_empty(task::kernel_root());
            match crate::process::starts_without_identity_map() {
                Some(program) => {
                    let gone = if kernel && program { "not" } else { "STILL" };
                    println!("identity map: {gone} in the page tables of the kernel and of programs");
                }
                None => println!("identity map: could not check (no memory for a program's page tables)"),
            }
            let image = crate::paging::image_is_protected(task::kernel_root());
            let split = if image { "none both writable and executable" } else { "NOT protected" };
            println!("kernel image pages:            {split}");
            if crate::phys::check() {
                let base = crate::phys::BASE;
                println!("physical memory map: at {base:#x}, supervisor only, not executable");
            } else {
                println!("physical memory map: MISSING");
            }
            let place = if crate::phys::kernel_is_high() { "in the upper half" } else { "NOT in the upper half" };
            println!("kernel image, heap and stacks: {place}");
            println!(
                "UMIP: {}",
                if umip { "on" } else { "off (kept off: guest programs may read the descriptor tables)" }
            );
            println!(
                "SMAP (kernel reads program memory only on purpose): {}",
                if smap { "on" } else { "not offered by this CPU" }
            );
            println!(
                "random numbers from hardware: {}",
                if crate::rng::hardware() { "yes" } else { "NO (timing jitter, not secure)" }
            );
            println!("{}", crate::session::status_line());
        }
        "threads" => task::thread_list().iter().for_each(|l| println!("{l}")),
        "cpus" => {
            let steals = task::steals();
            for (n, (id, switches)) in task::cpus().iter().enumerate() {
                println!("CPU {n}: APIC id {id}, {switches} context switches, {} stolen threads", steals[n]);
            }
        }
        "net" => match net::status() {
            Some(line) => println!("{line}"),
            None => println!("no network card (QEMU: -netdev user,id=n0 -device e1000,netdev=n0)"),
        },
        "ping" => ping(args),
        "dns" => match net::resolve(args.trim()) {
            Ok(ip) => println!("{} = {}", args.trim(), net::ip_text(ip)),
            Err(e) => {
                println!("dns: {e}");
                script::fail();
            }
        },
        "http" => http(args, false),
        "https" => http(args, true),
        "fetch" => fetch(args, files),
        "twoconn" => two_connections(args),
        "trust" => match args.trim() {
            "" => println!("{} trusted root certificates (built in and added)", crate::tls::root_count()),
            path => {
                match files.read(path.trim_matches('"')).map_err(String::from).and_then(|data| crate::tls::trust(&data))
                {
                    Ok(()) => println!("trusted: {} roots now", crate::tls::root_count()),
                    Err(e) => {
                        println!("trust: {e}");
                        script::fail();
                    }
                }
            }
        },
        "sound" => match hda::status() {
            Some(line) => println!("{line}"),
            None => println!("no sound card (QEMU: -device intel-hda -device hda-duplex)"),
        },
        "beep" => {
            let mut numbers = args.split_whitespace().map(|w| w.parse::<u32>());
            let (hz, ms) = (numbers.next().unwrap_or(Ok(440)), numbers.next().unwrap_or(Ok(300)));
            match (hz, ms) {
                (Ok(hz), Ok(ms)) if (20..=20_000).contains(&hz) && (1..=5000).contains(&ms) => {
                    if let Err(e) = hda::play(&hda::tone(hz, ms, 9000), 48000) {
                        println!("beep: {e}");
                    }
                }
                _ => {
                    println!("usage: beep [hertz 20-20000] [milliseconds 1-5000]");
                    script::fail();
                }
            }
        }
        "play" => match files.read(args.trim().trim_matches('"')).and_then(|data| hda::parse_wav(&data)) {
            Ok((samples, rate)) => {
                if let Err(e) = hda::play(&samples, rate) {
                    println!("play: {e}");
                }
            }
            Err(e) => {
                println!("play: {e}");
                script::fail();
            }
        },
        "dhcp" => println!("{}", if net::renew() { "address received" } else { "no answer from a DHCP server" }),
        "threadtest" => threadtest(),
        "sleeptest" => crate::sleepcheck::run(),
        "schedbench" => crate::schedbench::run(),
        "run" => run_program(args, runtime, files),
        "linux" => linux::run_linux(args, files),
        "native" => native::run_native(args, files),
        "testreport" => native::testreport(args, files),
        "int3" => {
            unsafe { core::arch::asm!("int3") }
            println!("returned from breakpoint");
        }
        "crash" => unsafe { core::arch::asm!("ud2") },
        // The ACPI calls are only reached if the firmware returns.
        "reboot" => {
            {
                let _identity = task::IdentityMap::enter(); // the firmware's code and data are there
                (runtime.reset_system)(efi::RESET_COLD, 0, 0, core::ptr::null());
            }
            println!("reboot failed: {}", acpi::reset());
        }
        "shutdown" => {
            {
                let _identity = task::IdentityMap::enter(); // the firmware's code and data are there
                (runtime.reset_system)(efi::RESET_SHUTDOWN, 0, 0, core::ptr::null());
            }
            println!("shutdown failed: {}", acpi::power_off());
        }
        "secureboot" => println!("Secure Boot: {}", crate::secureboot::state()),
        "acpi" => acpi::print_info(),
        "cpuinfo" => crate::shellcmd::cpuinfo(),
        "power" => crate::shellcmd::power(args),
        "firmware" => crate::shellcmd::firmware(args, files),
        "virt" => crate::shellcmd::virt(),
        "display" => crate::shellcmd::display(args),
        "vmtest" => crate::vm::vmtest(),
        #[cfg(feature = "linux-drivers")]
        "lxmod" if args.trim() == "gpu" => crate::lx::test_gpu(),
        #[cfg(feature = "linux-drivers")]
        "lxmod" if args.trim() == "intel" => crate::lx::test_intel(),
        #[cfg(feature = "linux-drivers")]
        "lxmod" if matches!(args.trim(), "nvidia" | "nvidia card") => crate::lx::test_nvidia(args.trim() != "nvidia"),
        #[cfg(feature = "linux-drivers")]
        "lxmod" => crate::lx::test(),
        #[cfg(feature = "linux-drivers")]
        "drivers" => crate::shellcmd::drivers(args, files),
        "irq" => {
            for line in crate::irq::report() {
                println!("{line}");
            }
        }
        "poweroff-acpi" => println!("poweroff-acpi failed: {}", acpi::power_off()),
        _ => files.execute(command, args),
    }
}

pub fn run(runtime: &'static efi::RuntimeServices) -> ! {
    deskterm::set_runtime(runtime); // `boot.ds` may start the desktop, whose terminals need it
    let mut files = Files::new();
    shellcmd::load_boot_settings();
    crate::autostart::load();
    files.mount_at_start();
    crate::autostart::run(crate::autostart::Which::Boot, runtime, &mut files);
    crate::autostart::run(crate::autostart::Which::Terminal, runtime, &mut files);
    crate::testlog::start();
    if let Some(text) = crate::settings::read_boot_file("autorun.txt") {
        input::script::load(&text);
    }
    vt::interact(runtime, &mut files)
}
