//! Shell commands for time, locale, keyboard layout, settings, DerpScript and the DerpOS login. `run` is called by the shell's
//! one dispatcher; it returns false for a command that is not one of these.

mod acronyms;
mod batchrun;
mod cal;
mod date;
mod display;
mod dos;
mod dosgfx;
mod doskeys;
mod dosnet;
mod dosopts;
#[cfg(feature = "linux-drivers")]
mod drivers;
mod edit;
mod firmware;
mod guest;
mod record;
mod streamtone;
mod volume;
#[cfg(feature = "linux-drivers")]
pub use drivers::drivers;
pub use firmware::firmware;
mod cpuinfo;
mod kbd;
mod locale;
mod location;
mod ntp;
mod pager;
mod power;
mod settings;
mod textui;
mod top;
mod tz;
mod virt;
pub use batchrun::{Kind, classify_file as classify_program};
pub use cpuinfo::cpuinfo;
pub use display::display;
pub use pager::show as page_text;
pub use power::power;
pub use virt::virt;
mod duress;
mod user;

use crate::efi;
use crate::files::Files;
use crate::println;
use crate::script::{self, Options};
use alloc::string::String;
use alloc::vec::Vec;

/// `ds [-q] [-n steps] <file> [arguments]`: runs a DerpScript. `-q` does not show the commands, `-n` lowers
/// the limit of steps (at most a million).
pub fn ds(args: &str, runtime: &efi::RuntimeServices, files: &mut Files) {
    let words = crate::pipe::words(args);
    let mut words = words.into_iter().peekable();
    let mut options = Options::default();
    loop {
        match words.peek().map(String::as_str) {
            Some("-q") => options.echo = false,
            Some("-n") => {
                words.next();
                match words.peek().and_then(|n| n.parse::<u64>().ok()) {
                    Some(n) => options.limit = n,
                    None => {
                        println!("usage: ds [-q] [-n steps] <file.ds> [arguments]");
                        script::fail();
                        return;
                    }
                }
            }
            _ => break,
        }
        words.next();
    }
    let rest: Vec<String> = words.collect();
    match rest.split_first() {
        Some((file, arguments)) => {
            script::run_file(file, arguments, options, runtime, files);
        }
        None => {
            println!("usage: ds [-q] [-n steps] <file.ds> [arguments]");
            script::fail();
        }
    }
}

/// Runs a script named as a command: `./name.ds args` or `name.ds args`.
pub fn run_script_command(command: &str, arguments: &[String], runtime: &efi::RuntimeServices, files: &mut Files) {
    script::run_file(command, arguments, Options::default(), runtime, files);
}

/// `source <file> [arguments]`: runs the lines of a file as commands, without showing them.
pub fn source(args: &str, runtime: &efi::RuntimeServices, files: &mut Files) {
    let words = crate::pipe::words(args);
    match words.split_first() {
        Some((file, arguments)) => {
            script::run_file(
                file,
                arguments,
                Options { echo: false, label: "source", ..Options::default() },
                runtime,
                files,
            );
        }
        None => {
            println!("usage: source <file> [arguments]");
            script::fail();
        }
    }
}

/// Runs the command if it is one of these.
pub fn run(command: &str, args: &str, runtime: &efi::RuntimeServices, files: &mut Files) -> bool {
    match command {
        "date" => date::date(args),
        "uptime" => date::uptime(),
        "cal" => cal::cal(args),
        "top" => top::top(args),
        "edit" => edit::edit(args, files),
        "less" | "more" => pager::pager(command, args, files),
        "backdoor" => acronyms::backdoor(),
        "callccp" => acronyms::call_ccp(),
        "callyahu" => acronyms::call_yahu(),
        "ntp" => ntp::ntp(args),
        "dos" => dos::dos(args, files, runtime),
        "guest" => guest::guest(args, files),
        "streamtone" => streamtone::streamtone(args),
        "volume" => volume::volume(args),
        "record" => record::record(args, files),
        "location" => location::location(args, files),
        "tz" => tz::tz(args),
        "timedatectl" => tz::timedatectl(args),
        "locale" => locale::locale(args),
        "kbd" => kbd::kbd(args),
        "settings" => settings::settings(args, files),
        "user" => user::user(args, files),
        "duress" => duress::duress(args, files),
        "passwd" => user::passwd(files),
        "login" => user::login(args, files),
        "logout" => user::logout(files),
        "whoami" => user::whoami(),
        "ds" => ds(args, runtime, files),
        "source" => source(args, runtime, files),
        _ if script::is_script(command) => run_script_command(command, &crate::pipe::words(args), runtime, files),
        _ => return script::run_builtin(command, args, files),
    }
    true
}

/// At startup: reads `derpos.conf` from the boot volume if there is one (without one, or with a damaged or too
/// large one, the defaults stay and nothing is asked of the user), then starts the clock synchronisation.
pub fn load_boot_settings() {
    // the clock and the keyboard start from their own static values: make them follow the defaults first
    crate::settings::Settings::default().apply();
    if let Some(line) = crate::settings::system::report() {
        println!("{line}");
    }
    match crate::settings::load_boot_volume() {
        Ok(Some(r)) => {
            println!("settings: derpos.conf loaded ({} lines used, {} ignored)", r.applied, r.ignored);
            for problem in &r.problems {
                println!("  {problem}");
            }
        }
        _ => println!(
            "Tip: no saved settings yet. Set your time zone and keyboard with `tz set`, `kbd set` (or in Settings on the desktop), then `settings save`."
        ),
    }
    if let Some(line) = crate::session::load_boot() {
        println!("{line}");
    }
    crate::clock::sync::start();
}
